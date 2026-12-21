//! Client synchronization state machine separating the durable committed mirror from
//! speculative local edits (`S05-02`).
//!
//! - Startup restores committed checkpoint -> pending sidecar -> contiguous remote tail ->
//!   speculative local outbox in exact order.
//! - Damage to the document's own checkpoint or journal surfaces an error (never hidden).
//! - Bad waiting remote changes are dropped, counted, and trigger `NEED` from the current
//!   committed vector via `take_resync_request`.
//! - Distinguishes `Saved on device / حُفظ على الجهاز` from `Synced / تمت المزامنة`.
//! - On quota exhaustion, surfaces unsaved state and blocks further edits until storage
//!   recovers or an authorized copy is saved.
//! - On `Denied`/`Protected`, isolates the refused batch + dependent suffix and rebuilds
//!   speculative state over the committed mirror (never subtracts untrusted edits).
//! - On `RESET`, creates an access-controlled encrypted recovery branch and installs the
//!   new epoch checkpoint with a fresh `PeerId`, never importing pre-floor bytes.

use crate::collab::recovery::{
    create_and_store_recovery_branch, guard_no_prefloor_import, ReceiptReconciler,
};
use crate::journal::{
    CommittedRemoteRow, JournalError, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::identity::{mint_op_id, PeerLease, PeerRegistry};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    decode_frame, encode_frame, AckPayload, Batch, Checkpoint, Codec, CollabError,
    CorruptInputCode, Cut, Digest, FrameBody, HelloPayload, InboundEvent, InboundSequencer, Intent,
    LocalOrigin, NeedPayload, NeedReason, OfferMetadata, OutboundSequencer, PeerId,
    PingPongPayload, ResetPayload, SnapshotPayload, Stamp, StreamDirection, SyncState,
    SyncStatusLabel, WireErrorCode, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES, RECONNECT_BASE_MS,
    RECONNECT_MAX_MS,
};
use maktab_protocol::{DocumentRole, OperationId};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

/// User-facing durability/sync status with explicit EN/AR distinction between
/// "Saved on device / حُفظ على الجهاز" and "Synced / تمت المزامنة".
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveStatus {
    UnsavedQuotaFull,
    SavedOnDevice,
    Synced,
    RecoveryRequired,
    Revoked,
}

impl SaveStatus {
    pub const fn label(self) -> SyncStatusLabel {
        match self {
            Self::UnsavedQuotaFull => SyncStatusLabel::UnsavedQuotaFull,
            Self::SavedOnDevice => SyncStatusLabel::SavedOnDevice,
            Self::Synced => SyncStatusLabel::Synced,
            Self::RecoveryRequired => SyncStatusLabel::RecoveryBranchReady,
            Self::Revoked => SyncStatusLabel::AccessRevoked,
        }
    }
}

/// Deterministic jittered exponential backoff capped at 30 seconds (`RECONNECT_MAX_MS`).
pub fn reconnect_backoff_ms(attempt: u32, jitter_seed: u64) -> u32 {
    let shift = attempt.min(10);
    let exp = RECONNECT_BASE_MS
        .saturating_mul(1u32 << shift)
        .min(RECONNECT_MAX_MS);
    // Deterministic +/-25% jitter in [0.75 * exp, min(exp, RECONNECT_MAX_MS)].
    let quarter = (exp / 4).max(1);
    let hash = jitter_seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(attempt));
    let jitter = (hash % u64::from(quarter)) as u32;
    exp.saturating_sub(quarter)
        .saturating_add(jitter)
        .min(RECONNECT_MAX_MS)
}

/// Side effect produced while processing an inbound server frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientAction {
    /// Encoded binary `maktab.collab.v1` frame ready to send to the server.
    SendBinary(Vec<u8>),
    /// Fetch verified checkpoint bytes from the authenticated same-region endpoint (no bearer URL).
    FetchSnapshot(SnapshotPayload),
    /// Server reset epoch; caller should fetch new checkpoint and pass to `complete_epoch_reset`.
    EpochResetRequired(ResetPayload),
    /// Socket must close and reconnect (or stay closed when `Revoked`).
    CloseSocket { retryable: bool },
}

/// Serialized client synchronization actor owning committed mirror + speculative live engine
/// + encrypted offline journal + binary `maktab.collab.v1` framing sequencers.
pub struct SyncClient<J: OfflineJournal> {
    scope: JournalScope,
    codec: Codec,
    schema: u16,
    epoch: u32,
    manifest: Digest,
    caps: EngineCapabilities,
    lease: PeerLease,
    tab_lease_id: Uuid,
    journal: J,
    committed_engine: Box<dyn CollabEngine>,
    live_engine: Box<dyn CollabEngine>,
    committed_lsn: u64,
    floor_lsn: u64,
    acl_generation: u64,
    policy_rev: u64,
    outbox: Vec<OutboxEntry>,
    next_local_seq: u64,
    state: SyncState,
    quota_exhausted: bool,
    revoked: bool,
    inbound: InboundSequencer,
    outbound: OutboundSequencer,
    heartbeat_ms: u64,
    last_activity_ms: u64,
    pending_ping_nonce: Option<u64>,
    missed_heartbeats: u8,
    next_ping_nonce: u64,
    dropped_remote_changes: u64,
    last_recovery_branch: Option<RecoveryBranchRecord>,
}

impl<J: OfflineJournal> SyncClient<J> {
    /// Open or restart a `SyncClient` from its encrypted [`OfflineJournal`].
    ///
    /// Restores in strict S05-02 order:
    /// 1. Committed checkpoint + optional pending sidecar
    /// 2. Contiguous committed remote tail
    /// 3. Active speculative local outbox batches
    ///
    /// Acquires an exclusive tab writer lease (`JournalError::LeaseConflict` if another tab
    /// holds it). Damage to the document's own checkpoint or journal returns an error.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        scope: JournalScope,
        codec: Codec,
        schema: u16,
        initial_epoch: u32,
        manifest: Digest,
        acl_generation: u64,
        policy_rev: u64,
        tab_lease_id: Uuid,
        caps: EngineCapabilities,
        mut lease: PeerLease,
        mut journal: J,
    ) -> Result<Self, JournalError> {
        journal.acquire_writer_lease(scope, tab_lease_id)?;
        let loaded = journal.load_doc(scope)?;

        let mut epoch = initial_epoch;
        let mut committed_lsn = 0u64;
        let mut outbox = Vec::new();
        let mut remote_tail = Vec::new();
        let mut committed_cp = None;
        let mut revoked = false;

        if let Some(doc) = loaded {
            if doc.revoked {
                revoked = true;
            }
            epoch = doc.epoch.max(1);
            committed_lsn = doc.committed_lsn;
            if doc.peer == lease.peer() {
                lease.sync_min_counter(doc.peer_counter);
            }
            committed_cp = doc.committed_checkpoint;
            remote_tail = doc.remote_tail;
            outbox = doc.outbox;
        }

        let cfg = EngineConfig {
            doc_id: scope.doc_id,
            codec,
            schema,
            epoch,
            peer: lease.peer(),
            manifest,
        };
        let mut committed_engine =
            open_engine(cfg, caps).map_err(|_| JournalError::CorruptStorage)?;
        let mut dropped_remote_changes = 0u64;

        // 1. Restore committed checkpoint + optional pending sidecar.
        if let Some(ref cp) = committed_cp {
            committed_engine
                .restore(cp)
                .map_err(|_| JournalError::CorruptStorage)?;
            dropped_remote_changes =
                dropped_remote_changes.saturating_add(committed_engine.dropped_waiting_changes());
        }

        // 2. Replay contiguous remote tail onto committed mirror.
        for row in &remote_tail {
            if row.epoch == epoch {
                if committed_engine.import(&row.raw).is_err() {
                    dropped_remote_changes = dropped_remote_changes.saturating_add(1);
                } else {
                    committed_lsn = committed_lsn.max(row.lsn);
                }
            }
        }

        // 3. Build speculative live engine over committed mirror + active local outbox.
        let live_engine = rebuild_live_engine(cfg, caps, committed_engine.as_mut(), &outbox)
            .map_err(|_| JournalError::CorruptStorage)?;

        let next_local_seq = outbox
            .iter()
            .map(|e| e.local_seq)
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        let live_clock = live_engine
            .peer_clock_in_stamp(&live_engine.stamp(), lease.peer())
            .unwrap_or(0);
        if !revoked {
            journal.save_doc_meta(
                scope,
                epoch,
                committed_lsn,
                lease.peer(),
                lease.counter(),
                live_clock,
            )?;
        }

        Ok(Self {
            scope,
            codec,
            schema,
            epoch,
            manifest,
            caps,
            lease,
            tab_lease_id,
            journal,
            committed_engine,
            live_engine,
            committed_lsn,
            floor_lsn: 0,
            acl_generation,
            policy_rev,
            outbox,
            next_local_seq,
            state: if revoked {
                SyncState::Revoked
            } else {
                SyncState::Offline
            },
            quota_exhausted: false,
            revoked,
            inbound: InboundSequencer::new(StreamDirection::ServerToClient),
            outbound: OutboundSequencer::new(),
            heartbeat_ms: u64::from(HEARTBEAT_INTERVAL_MS),
            last_activity_ms: 0,
            pending_ping_nonce: None,
            missed_heartbeats: 0,
            next_ping_nonce: 1,
            dropped_remote_changes,
            last_recovery_branch: None,
        })
    }

    pub fn close(mut self, registry: &mut PeerRegistry) -> J {
        let _ = self
            .journal
            .release_writer_lease(self.scope, self.tab_lease_id);
        registry.release(self.lease);
        self.journal
    }

    pub fn state(&self) -> SyncState {
        self.state
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn peer(&self) -> PeerId {
        self.lease.peer()
    }

    pub fn committed_lsn(&self) -> u64 {
        self.committed_lsn
    }

    pub fn committed_stamp(&self) -> Stamp {
        self.committed_engine.stamp()
    }

    pub fn live_stamp(&self) -> Stamp {
        self.live_engine.stamp()
    }

    pub fn outbox(&self) -> &[OutboxEntry] {
        &self.outbox
    }

    pub fn journal(&self) -> &J {
        &self.journal
    }

    pub fn journal_mut(&mut self) -> &mut J {
        &mut self.journal
    }

    pub fn dropped_remote_changes(&self) -> u64 {
        self.dropped_remote_changes
            .saturating_add(self.committed_engine.dropped_waiting_changes())
    }

    pub fn last_recovery_branch(&self) -> Option<&RecoveryBranchRecord> {
        self.last_recovery_branch.as_ref()
    }

    pub fn project_live(&self) -> Result<SemanticDoc, CollabError> {
        self.live_engine.project()
    }

    pub fn project_committed(&self) -> Result<SemanticDoc, CollabError> {
        self.committed_engine.project()
    }

    /// Current bilingual-ready durability & sync indicator.
    pub fn save_status(&self) -> SaveStatus {
        if self.revoked || self.state == SyncState::Revoked {
            return SaveStatus::Revoked;
        }
        if self.quota_exhausted {
            return SaveStatus::UnsavedQuotaFull;
        }
        if self.state == SyncState::Recovering {
            return SaveStatus::RecoveryRequired;
        }
        let has_unacked = self
            .outbox
            .iter()
            .any(|e| matches!(e.state, OutboxState::Pending));
        if has_unacked {
            SaveStatus::SavedOnDevice
        } else {
            SaveStatus::Synced
        }
    }

    /// Clear quota exhaustion flag after the user freed storage or saved an authorized copy.
    pub fn clear_quota_exhaustion(&mut self) {
        self.quota_exhausted = false;
    }

    /// Apply a local edit offline or online:
    /// 1. Refuses if revoked or quota exhausted (prevents unsaved edits from piling up).
    /// 2. Prepares delta on `live_engine` without mutating it.
    /// 3. Commits encrypted entry atomically to [`OfflineJournal`] BEFORE promoting `live_engine`.
    /// 4. Returns `Batch` only after durable local save completes ("Saved on device").
    pub fn apply_local_edit(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<Batch, JournalError> {
        if self.revoked || self.state == SyncState::Revoked {
            return Err(JournalError::Revoked);
        }
        if self.quota_exhausted {
            return Err(JournalError::QuotaExhausted);
        }
        let mut prepared = self
            .live_engine
            .prepare_transact(origin, intent)
            .map_err(|_| JournalError::IoFailed)?;
        let prev_counter = self.lease.counter();
        let new_counter = self.lease.next_counter();
        let op_id = mint_op_id(self.scope.doc_id, self.lease.peer(), new_counter);
        prepared.batch.op_id = op_id;

        let local_seq = self.next_local_seq;
        let entry = OutboxEntry {
            epoch: self.epoch,
            local_seq,
            op_id,
            peer: self.lease.peer(),
            base: prepared.batch.base.clone(),
            intent: prepared.batch.intent.clone(),
            raw: prepared.batch.raw.clone(),
            digest: sha256_digest(&prepared.batch.raw),
            state: OutboxState::Pending,
        };

        if let Err(err) = self.journal.append_outbox_atomic(
            self.scope,
            &entry,
            new_counter,
            prepared.post_engine_clock,
        ) {
            self.lease.rollback_counter(prev_counter);
            self.live_engine.abort_prepared();
            if err == JournalError::QuotaExhausted {
                self.quota_exhausted = true;
            }
            return Err(err);
        }

        let batch = self
            .live_engine
            .commit_prepared(prepared)
            .map_err(|_| JournalError::CorruptStorage)?;
        self.next_local_seq = local_seq.saturating_add(1);
        self.outbox.push(entry);

        tracing::info!(
            name: "journal.flush",
            codec = self.codec.as_str(),
            epoch = u64::from(self.epoch),
            lsn = self.committed_lsn,
            byte_count = batch.raw.len() as u64,
            queue_depth = self.outbox.len() as u64,
            outcome = "committed",
            reason = "none",
        );

        Ok(batch)
    }

    /// Start (or restart) a WebSocket connection: resets stream sequencers and emits `HELLO`
    /// carrying ONLY the committed watermark and vector (never speculative edits).
    pub fn begin_connect(
        &mut self,
        now_ms: u64,
        discovery_zero_epoch: bool,
    ) -> Result<Vec<u8>, CollabError> {
        if self.revoked || self.state == SyncState::Revoked {
            return Err(CollabError::PermissionDenied);
        }
        self.inbound = InboundSequencer::new(StreamDirection::ServerToClient);
        self.outbound = OutboundSequencer::new();
        self.last_activity_ms = now_ms;
        self.pending_ping_nonce = None;
        self.missed_heartbeats = 0;
        self.state = SyncState::Negotiating;

        let committed_stamp = self.committed_engine.stamp();
        let hello = HelloPayload {
            codec: self.codec,
            schema: self.schema,
            peer: self.lease.peer(),
            vector: committed_stamp.vector,
            frontier: committed_stamp.frontier,
            last_lsn: self.committed_lsn,
            generation: self.acl_generation,
            capabilities: 1,
        };
        let seq = self.outbound.next_single()?;
        let wire_epoch = if discovery_zero_epoch { 0 } else { self.epoch };
        encode_frame(self.scope.doc_id, wire_epoch, seq, &FrameBody::Hello(hello))
    }

    /// Emit `NEED` from the current committed vector whenever `take_resync_request()` fires
    /// (e.g., after a bad waiting or stored remote change was dropped).
    pub fn poll_resync_need(&mut self) -> Result<Option<Vec<u8>>, CollabError> {
        if !self.committed_engine.take_resync_request() {
            return Ok(None);
        }
        let seq = self.outbound.next_single()?;
        let need = NeedPayload {
            after_lsn: self.committed_lsn,
            vector: self.committed_engine.stamp().vector,
            reason: NeedReason::ResyncRequested,
        };
        Ok(Some(encode_frame(
            self.scope.doc_id,
            self.epoch,
            seq,
            &FrameBody::Need(need),
        )?))
    }

    /// Encode all pending local outbox entries in dependency order as `(OFFER, UPDATE)` pairs.
    pub fn flush_pending_offers(&mut self) -> Result<Vec<Vec<u8>>, CollabError> {
        if self.state != SyncState::Live && self.state != SyncState::Sending {
            return Ok(Vec::new());
        }
        let mut frames = Vec::new();
        for entry in &self.outbox {
            if entry.epoch != self.epoch || !matches!(entry.state, OutboxState::Pending) {
                continue;
            }
            let intent_json =
                serde_json::to_vec(&entry.intent).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidCbor,
                })?;
            let meta = OfferMetadata::from_parts(
                entry.op_id,
                entry.peer,
                entry.base.clone(),
                intent_json,
                entry.raw.len(),
                entry.digest,
                self.policy_rev,
            )?;
            let (o_seq, u_seq) = self.outbound.next_pair()?;
            frames.push(encode_frame(
                self.scope.doc_id,
                self.epoch,
                o_seq,
                &FrameBody::Offer(meta),
            )?);
            frames.push(encode_frame(
                self.scope.doc_id,
                self.epoch,
                u_seq,
                &FrameBody::Update(entry.raw.clone()),
            )?);
        }
        if !frames.is_empty() {
            self.state = SyncState::Sending;
        }
        Ok(frames)
    }

    /// Advance client heartbeat timer (10 s PING cadence; close after 3 consecutive misses).
    pub fn on_timer(&mut self, now_ms: u64) -> Vec<ClientAction> {
        if matches!(
            self.state,
            SyncState::Offline | SyncState::Revoked | SyncState::Recovering
        ) {
            return Vec::new();
        }
        if now_ms.saturating_sub(self.last_activity_ms) < self.heartbeat_ms {
            return Vec::new();
        }
        self.last_activity_ms = now_ms;
        if self.pending_ping_nonce.is_some() {
            self.missed_heartbeats = self.missed_heartbeats.saturating_add(1);
            if self.missed_heartbeats >= HEARTBEAT_MAX_MISSES {
                self.on_disconnect();
                return vec![ClientAction::CloseSocket { retryable: true }];
            }
        }
        let nonce = self.next_ping_nonce;
        self.next_ping_nonce = self.next_ping_nonce.saturating_add(1);
        self.pending_ping_nonce = Some(nonce);
        let Ok(seq) = self.outbound.next_single() else {
            self.on_disconnect();
            return vec![ClientAction::CloseSocket { retryable: true }];
        };
        match encode_frame(
            self.scope.doc_id,
            self.epoch.max(1),
            seq,
            &FrameBody::Ping(PingPongPayload { nonce }),
        ) {
            Ok(bytes) => vec![ClientAction::SendBinary(bytes)],
            Err(_) => {
                self.on_disconnect();
                vec![ClientAction::CloseSocket { retryable: true }]
            }
        }
    }

    /// Handle socket disconnect cleanly: discards incomplete inbound pair and moves to `Offline`.
    pub fn on_disconnect(&mut self) {
        self.inbound.reset_on_disconnect();
        if self.state != SyncState::Revoked && self.state != SyncState::Recovering {
            self.state = SyncState::Offline;
        }
    }

    /// Process one binary `maktab.collab.v1` frame received from the home-region server.
    pub fn on_server_binary(
        &mut self,
        bytes: &[u8],
        now_ms: u64,
        purge_on_revoke: bool,
    ) -> Result<Vec<ClientAction>, JournalError> {
        self.last_activity_ms = now_ms;
        let frame = decode_frame(bytes, Some(self.scope.doc_id))
            .map_err(|_| JournalError::CorruptStorage)?;
        let event = self
            .inbound
            .accept(frame, |raw| sha256_digest(raw).0)
            .map_err(|_| JournalError::CorruptStorage)?;

        match event {
            InboundEvent::OfferReserved { .. } => Ok(Vec::new()),
            InboundEvent::PairReady(pair) => {
                let Some(lsn) = pair.offer.lsn else {
                    return Err(JournalError::CorruptStorage);
                };
                // Guard against pre-floor / old-epoch bytes ever entering a shallow document.
                if guard_no_prefloor_import(self.epoch, self.floor_lsn, pair.epoch, Some(lsn))
                    .is_err()
                {
                    return Ok(Vec::new());
                }
                // Duplicate already-applied LSN is harmless.
                if lsn <= self.committed_lsn {
                    return Ok(Vec::new());
                }
                // Gap detected: request missing tail via NEED without skipping.
                if lsn != self.committed_lsn + 1 {
                    let seq = self
                        .outbound
                        .next_single()
                        .map_err(|_| JournalError::IoFailed)?;
                    let need = encode_frame(
                        self.scope.doc_id,
                        self.epoch,
                        seq,
                        &FrameBody::Need(NeedPayload {
                            after_lsn: self.committed_lsn,
                            vector: self.committed_engine.stamp().vector,
                            reason: NeedReason::MissingTail,
                        }),
                    )
                    .map_err(|_| JournalError::IoFailed)?;
                    return Ok(vec![ClientAction::SendBinary(need)]);
                }

                // Atomically persist contiguous inbound row + cursor.
                let row = CommittedRemoteRow {
                    lsn,
                    epoch: pair.epoch,
                    op_id: pair.offer.op_id,
                    raw: pair.raw.clone(),
                };
                self.journal
                    .append_committed_remote_atomic(self.scope, &row)?;
                self.committed_lsn = lsn;

                if self.committed_engine.import(&pair.raw).is_err() {
                    self.dropped_remote_changes = self.dropped_remote_changes.saturating_add(1);
                }

                // Prune local outbox batch once its committed echo arrives.
                if self.outbox.iter().any(|e| e.op_id == pair.offer.op_id) {
                    self.journal
                        .prune_outbox_entry(self.scope, pair.offer.op_id)?;
                    self.outbox.retain(|e| e.op_id != pair.offer.op_id);
                }

                self.rebuild_speculative_live()?;
                if self.state == SyncState::CatchingUp || self.state == SyncState::Sending {
                    self.state = SyncState::Live;
                }

                let mut actions = Vec::new();
                if let Ok(Some(need)) = self.poll_resync_need() {
                    actions.push(ClientAction::SendBinary(need));
                }
                Ok(actions)
            }
            InboundEvent::Control(ctrl) => match ctrl.body {
                FrameBody::Welcome(w) => {
                    if w.codec != self.codec || w.schema != self.schema {
                        self.on_disconnect();
                        return Ok(vec![ClientAction::CloseSocket { retryable: false }]);
                    }
                    self.epoch = ctrl.header.epoch.max(self.epoch);
                    self.floor_lsn = w.floor_lsn;
                    self.acl_generation = w.generation;
                    self.heartbeat_ms = u64::from(w.heartbeat_ms);
                    self.state = if self.committed_lsn < w.head_lsn {
                        SyncState::CatchingUp
                    } else {
                        SyncState::Live
                    };
                    Ok(Vec::new())
                }
                FrameBody::Ack(ack) => {
                    self.handle_ack(ack)?;
                    Ok(Vec::new())
                }
                FrameBody::Snapshot(snap) => {
                    self.state = SyncState::CatchingUp;
                    Ok(vec![ClientAction::FetchSnapshot(snap)])
                }
                FrameBody::Reset(reset) => {
                    self.state = SyncState::Recovering;
                    Ok(vec![ClientAction::EpochResetRequired(reset)])
                }
                FrameBody::Error(err) => self.handle_error(err.op_id, err.code, purge_on_revoke),
                FrameBody::Ping(p) => {
                    let seq = self
                        .outbound
                        .next_single()
                        .map_err(|_| JournalError::IoFailed)?;
                    let pong = encode_frame(
                        self.scope.doc_id,
                        self.epoch.max(1),
                        seq,
                        &FrameBody::Pong(p),
                    )
                    .map_err(|_| JournalError::IoFailed)?;
                    Ok(vec![ClientAction::SendBinary(pong)])
                }
                FrameBody::Pong(p) => {
                    if self.pending_ping_nonce == Some(p.nonce) {
                        self.pending_ping_nonce = None;
                        self.missed_heartbeats = 0;
                    }
                    Ok(Vec::new())
                }
                FrameBody::Need(_) | FrameBody::Presence(_) => Ok(Vec::new()),
                _ => Err(JournalError::CorruptStorage),
            },
        }
    }

    fn handle_ack(&mut self, ack: AckPayload) -> Result<(), JournalError> {
        // ACK marks server durability ONLY; never skips gaps and never prunes until echo or snapshot.
        for entry in &mut self.outbox {
            if entry.op_id == ack.op_id {
                entry.state = OutboxState::Acked { lsn: ack.lsn };
                self.journal
                    .update_outbox_state(self.scope, ack.op_id, entry.state)?;
                break;
            }
        }
        if self.state == SyncState::Sending {
            self.state = SyncState::Live;
        }
        Ok(())
    }

    fn handle_error(
        &mut self,
        op_id: Option<OperationId>,
        code: WireErrorCode,
        purge_on_revoke: bool,
    ) -> Result<Vec<ClientAction>, JournalError> {
        match code {
            WireErrorCode::Revoked => {
                self.revoked = true;
                self.state = SyncState::Revoked;
                self.inbound.reset_on_disconnect();
                self.journal.revoke_document(self.scope, purge_on_revoke)?;
                if purge_on_revoke {
                    self.outbox.clear();
                }
                Ok(vec![ClientAction::CloseSocket { retryable: false }])
            }
            WireErrorCode::Denied | WireErrorCode::Protected | WireErrorCode::StaleEpoch => {
                // Isolate the refused batch AND all dependent suffix batches, then rebuild
                // speculative live state cleanly over committed history.
                if let Some(refused_id) = op_id {
                    let mut isolate = false;
                    for entry in &mut self.outbox {
                        if entry.op_id == refused_id {
                            isolate = true;
                        }
                        if isolate {
                            entry.state = OutboxState::isolated(code);
                            self.journal.update_outbox_state(
                                self.scope,
                                entry.op_id,
                                entry.state,
                            )?;
                        }
                    }
                    self.rebuild_speculative_live()?;
                }
                Ok(Vec::new())
            }
            WireErrorCode::Unavailable | WireErrorCode::LeaseLost | WireErrorCode::RateLimited => {
                self.on_disconnect();
                Ok(vec![ClientAction::CloseSocket { retryable: true }])
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Verify and atomically install a checkpoint downloaded from the authenticated
    /// same-region streaming endpoint (keyed by `checkpoint_id`).
    pub fn install_verified_snapshot(
        &mut self,
        expected: &SnapshotPayload,
        cp: Checkpoint,
    ) -> Result<(), JournalError> {
        if cp.at.codec != self.codec
            || cp.at.schema != self.schema
            || cp.at.epoch != expected.stamp.epoch
            || cp.manifest != expected.manifest
            || cp.snapshot.len() as u64 != expected.size
            || sha256_digest(&cp.snapshot) != expected.digest
        {
            return Err(JournalError::CorruptStorage);
        }
        if let Some(expected_pend_digest) = expected.pending_digest {
            let Some(ref p_bytes) = cp.pending else {
                return Err(JournalError::CorruptStorage);
            };
            if sha256_digest(p_bytes) != expected_pend_digest {
                return Err(JournalError::CorruptStorage);
            }
        }
        if cp.at.epoch != self.epoch {
            return Err(JournalError::CorruptStorage);
        }

        // Verify restore into a fresh engine before touching durable storage.
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: cp.manifest,
        };
        let mut fresh_committed =
            open_engine(cfg, self.caps).map_err(|_| JournalError::CorruptStorage)?;
        fresh_committed
            .restore(&cp)
            .map_err(|_| JournalError::CorruptStorage)?;

        self.journal
            .save_committed_checkpoint_atomic(self.scope, expected.at_lsn, &cp)?;
        self.committed_engine = fresh_committed;
        self.committed_lsn = self.committed_lsn.max(expected.at_lsn);
        self.floor_lsn = self.floor_lsn.max(expected.at_lsn);

        // Prune any local outbox batches already confirmed at or below `expected.at_lsn`.
        let mut to_prune = Vec::new();
        for entry in &self.outbox {
            if let OutboxState::Acked { lsn } | OutboxState::Confirmed { lsn } = entry.state {
                if lsn <= expected.at_lsn {
                    to_prune.push(entry.op_id);
                }
            }
        }
        for op_id in to_prune {
            self.journal.prune_outbox_entry(self.scope, op_id)?;
            self.outbox.retain(|e| e.op_id != op_id);
        }

        self.rebuild_speculative_live()?;
        self.state = SyncState::Live;
        Ok(())
    }

    /// Complete a shallow epoch `RESET`:
    /// 1. Preserve old base checkpoint + unsent outbox as an encrypted recovery branch,
    ///    reconciling lost ACKs against `reconciler`.
    /// 2. Allocate a fresh `PeerId` from `registry`.
    /// 3. Install the new-epoch verified checkpoint into a fresh engine without ever
    ///    importing pre-floor bytes.
    #[allow(clippy::too_many_arguments)]
    pub fn complete_epoch_reset(
        &mut self,
        reset: &ResetPayload,
        new_epoch_cp: Checkpoint,
        branch_id: Uuid,
        now_ms: u64,
        reconciler: &dyn ReceiptReconciler,
        registry: &mut PeerRegistry,
    ) -> Result<RecoveryBranchRecord, JournalError> {
        if self.revoked {
            return Err(JournalError::Revoked);
        }
        if new_epoch_cp.at.epoch != reset.current_epoch || reset.current_epoch <= self.epoch {
            return Err(JournalError::CorruptStorage);
        }

        // 1. Preserve old base checkpoint + unsent outbox before switching epoch.
        let old_base_cp = self
            .committed_engine
            .checkpoint(Cut::Full)
            .map_err(|_| JournalError::CorruptStorage)?;
        let old_outbox = core::mem::take(&mut self.outbox);
        for e in &old_outbox {
            let _ = self.journal.prune_outbox_entry(self.scope, e.op_id);
        }
        let branch = create_and_store_recovery_branch(
            &mut self.journal,
            self.scope,
            branch_id,
            self.epoch,
            reset.current_epoch,
            now_ms,
            old_base_cp,
            old_outbox,
            reconciler,
        )?;

        // 2. Allocate fresh PeerId so old-epoch peer clocks are never reused on the new epoch.
        let writer_id = self.lease.writer_id().to_owned();
        let fresh_lease = registry
            .allocate_exclusive(self.scope.doc_id, writer_id)
            .map_err(|_| JournalError::CryptoFailed)?;
        let fresh_peer = fresh_lease.peer();

        // 3. Install new-epoch checkpoint in a fresh engine (never importing old-epoch bytes!).
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: reset.current_epoch,
            peer: fresh_peer,
            manifest: new_epoch_cp.manifest,
        };
        let mut new_committed =
            open_engine(cfg, self.caps).map_err(|_| JournalError::CorruptStorage)?;
        new_committed
            .restore(&new_epoch_cp)
            .map_err(|_| JournalError::CorruptStorage)?;
        let mut new_live = open_engine(cfg, self.caps).map_err(|_| JournalError::CorruptStorage)?;
        new_live
            .restore(&new_epoch_cp)
            .map_err(|_| JournalError::CorruptStorage)?;

        self.journal.save_committed_checkpoint_atomic(
            self.scope,
            reset.floor_lsn,
            &new_epoch_cp,
        )?;
        self.journal.save_doc_meta(
            self.scope,
            reset.current_epoch,
            reset.floor_lsn,
            fresh_peer,
            0,
            0,
        )?;

        let old_lease = core::mem::replace(&mut self.lease, fresh_lease);
        registry.release(old_lease);
        self.epoch = reset.current_epoch;
        self.floor_lsn = reset.floor_lsn;
        self.committed_lsn = reset.floor_lsn;
        self.manifest = new_epoch_cp.manifest;
        self.committed_engine = new_committed;
        self.live_engine = new_live;
        self.last_recovery_branch = Some(branch.clone());
        self.state = SyncState::Recovering;
        Ok(branch)
    }

    /// Reapply selected reviewed intents from a recovery branch as NEW authorized operations
    /// with fresh `op_id`s on the current epoch.
    pub fn reapply_recovered_intents(
        &mut self,
        role: DocumentRole,
        intents: Vec<Intent>,
    ) -> Result<Vec<Batch>, JournalError> {
        if self.revoked || !matches!(role, DocumentRole::Owner | DocumentRole::Editor) {
            return Err(JournalError::Revoked);
        }
        let mut created = Vec::with_capacity(intents.len());
        for intent in intents {
            let origin = LocalOrigin {
                doc_id: self.scope.doc_id,
                account_id: self.scope.account_id,
                peer: self.lease.peer(),
                action_group: Uuid::nil(),
                source: maktab_protocol::collab::ActionSource::UserEdit,
                role,
            };
            let batch = self.apply_local_edit(origin, intent)?;
            created.push(batch);
        }
        self.state = SyncState::Live;
        Ok(created)
    }

    /// Persist a full committed checkpoint (including optional pending sidecar) locally,
    /// clearing any older sidecar when `pending` is `None`.
    pub fn persist_local_checkpoint(&mut self) -> Result<Checkpoint, JournalError> {
        if self.revoked {
            return Err(JournalError::Revoked);
        }
        let cp = self
            .committed_engine
            .checkpoint(Cut::Full)
            .map_err(|_| JournalError::CorruptStorage)?;
        self.journal
            .save_committed_checkpoint_atomic(self.scope, self.committed_lsn, &cp)?;
        Ok(cp)
    }

    /// Attempt to import raw remote bytes directly into the committed mirror — rejects
    /// pre-floor or old-epoch bytes so a shallow document is never polluted.
    pub fn import_committed_checked(
        &mut self,
        incoming_epoch: u32,
        incoming_lsn: u64,
        op_id: OperationId,
        raw: &[u8],
    ) -> Result<(), WireErrorCode> {
        guard_no_prefloor_import(
            self.epoch,
            self.floor_lsn,
            incoming_epoch,
            Some(incoming_lsn),
        )?;
        let row = CommittedRemoteRow {
            lsn: incoming_lsn,
            epoch: incoming_epoch,
            op_id,
            raw: raw.to_vec(),
        };
        self.journal
            .append_committed_remote_atomic(self.scope, &row)
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        self.committed_lsn = incoming_lsn;
        self.committed_engine
            .import(raw)
            .map_err(|_| WireErrorCode::InvalidFrame)?;
        self.rebuild_speculative_live()
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        Ok(())
    }

    /// Return the set of isolated (refused) operation IDs currently quarantined from live state.
    pub fn isolated_op_ids(&self) -> BTreeSet<OperationId> {
        self.outbox
            .iter()
            .filter(|e| matches!(e.state, OutboxState::Isolated { .. }))
            .map(|e| e.op_id)
            .collect()
    }

    fn rebuild_speculative_live(&mut self) -> Result<(), JournalError> {
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        self.live_engine =
            rebuild_live_engine(cfg, self.caps, self.committed_engine.as_mut(), &self.outbox)
                .map_err(|_| JournalError::CorruptStorage)?;
        Ok(())
    }
}

fn rebuild_live_engine(
    cfg: EngineConfig,
    caps: EngineCapabilities,
    committed: &mut dyn CollabEngine,
    outbox: &[OutboxEntry],
) -> Result<Box<dyn CollabEngine>, CollabError> {
    let cp = committed.checkpoint(Cut::Full)?;
    let mut live = open_engine(cfg, caps)?;
    if !cp.snapshot.is_empty() {
        live.restore(&cp)?;
    }
    for entry in outbox {
        if entry.epoch == cfg.epoch && entry.state.is_active_speculative() && !entry.raw.is_empty()
        {
            let _ = live.import(&entry.raw);
        }
    }
    Ok(live)
}

fn sha256_digest(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let out: [u8; 32] = hasher.finalize().into();
    Digest(out)
}
