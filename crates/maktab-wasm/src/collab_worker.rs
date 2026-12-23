//! Web Worker binary `maktab.collab.v1` frame codec and sanitized host bridge (`S05-02`).
//!
//! Intentionally depends ONLY on `maktab-protocol`, `sha2`, `tracing`, and `uuid` (zero
//! `loro`/`yrs`/`tokio` dependency) so all five single-engine WASM workers remain strictly
//! isolated and within the launcher/worker transfer budgets while sharing byte-identical
//! `maktab.collab.v1` wire framing with native clients and the regional server.
//!
//! Status labels are derived strictly from durable state and outstanding operations:
//! - Never reports `Synced` when pending/acked/rejected operations exist, when a snapshot
//!   is in flight, or when `committed_lsn < server_head_lsn`.
//! - Verifies BOTH `op_id` and `sha256` digest on every `ACK`.
//! - Reports `EpochResetPending` on `RESET` until `mark_recovery_branch_saved()` confirms
//!   the recovery branch is durably stored.

use maktab_protocol::collab::{
    decode_frame, encode_frame, Digest, EntityId, FrameBody, FrameHeader, HelloPayload,
    InboundEvent, InboundSequencer, NeedPayload, NeedReason, OfferMetadata, OutboundSequencer,
    PeerId, PingPongPayload, StreamDirection, SyncState, SyncStatusLabel, WireErrorCode, WireFrame,
    COLLAB_SUBPROTOCOL, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{DocumentId, OperationId};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Sanitized host-bridge notification emitted by [`CollabWorkerBridge`] to the UI shell.
/// Never carries raw document text, credentials, URLs, or local filenames.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerBridgeNotice {
    pub state: SyncState,
    pub status_en: &'static str,
    pub status_ar: &'static str,
    pub epoch: u32,
    pub head_lsn: u64,
    pub error_code: Option<WireErrorCode>,
}

/// Outbound frame or lifecycle command returned by [`CollabWorkerBridge`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkerBridgeOutput {
    SendBinary(Vec<u8>),
    DeliverUpdate {
        offer: OfferMetadata,
        raw: Vec<u8>,
    },
    /// D9 & E4: Instruct the host to durably prune a confirmed/retired outbox operation (e.g.
    /// when a matching `ACK` arrives with `ack.lsn <= committed_lsn`, or when a snapshot
    /// covers previously ACKed operations).
    PruneOutboxOp {
        op_id: OperationId,
        lsn: u64,
    },
    /// Instruct the host to isolate a terminally rejected local outbox operation and expose
    /// recovery / separate-copy review rather than keeping it pending forever.
    IsolateOutboxOp {
        op_id: OperationId,
        code: WireErrorCode,
    },
    /// E3: Instruct the host to save an encrypted recovery branch for an accepted local edit
    /// whose target node was concurrently deleted (invisible in the projected document).
    SaveShadowedEditRecovery {
        op_id: OperationId,
        lsn: u64,
    },
    Notice(WorkerBridgeNotice),
    RequestSnapshot {
        checkpoint_id: uuid::Uuid,
        at_lsn: u64,
    },
    CloseSocket {
        retryable: bool,
    },
}

/// Single-threaded WASM Web Worker bridge for binary `maktab.collab.v1` framing.
pub struct CollabWorkerBridge {
    doc_id: DocumentId,
    peer: PeerId,
    epoch: u32,
    committed_lsn: u64,
    server_head_lsn: u64,
    state: SyncState,
    pending_ops: BTreeMap<OperationId, Digest>,
    /// E4: Track each ACKed operation alongside its server-assigned LSN so a subsequent
    /// snapshot installation settles and prunes every covered ACK cleanly.
    acked_ops: BTreeMap<OperationId, u64>,
    in_flight_deliveries: BTreeMap<u64, (OperationId, Digest, Vec<u8>)>,
    rejected_ops: BTreeSet<OperationId>,
    /// E3: Local content-adding operation targets tracked for shadowed-edit detection.
    local_op_targets: BTreeMap<OperationId, Vec<EntityId>>,
    /// E3: Entity IDs observed as deleted in committed remote updates (cleared on recreate).
    deleted_targets: BTreeSet<EntityId>,
    /// E3: Accepted local operations whose target became invisible due to a concurrent delete
    /// and must be preserved in a recovery branch (never plain `Synced`).
    shadowed_recovery_ops: BTreeSet<OperationId>,
    storage_persisted: bool,
    session_expired: bool,
    pending_snapshot: bool,
    has_installed_snapshot: bool,
    continuation_needed: bool,
    recovery_branch_saved: bool,
    inbound: InboundSequencer,
    outbound: OutboundSequencer,
    heartbeat_ms: u64,
    last_activity_ms: u64,
    pending_ping_nonce: Option<u64>,
    missed_heartbeats: u8,
    next_ping_nonce: u64,
}

impl CollabWorkerBridge {
    pub const SUBPROTOCOL: &'static str = COLLAB_SUBPROTOCOL;

    pub fn new(doc_id: DocumentId, peer: PeerId, epoch: u32, committed_lsn: u64) -> Self {
        Self {
            doc_id,
            peer,
            epoch,
            committed_lsn,
            server_head_lsn: committed_lsn,
            state: SyncState::Offline,
            pending_ops: BTreeMap::new(),
            acked_ops: BTreeMap::new(),
            in_flight_deliveries: BTreeMap::new(),
            rejected_ops: BTreeSet::new(),
            local_op_targets: BTreeMap::new(),
            deleted_targets: BTreeSet::new(),
            shadowed_recovery_ops: BTreeSet::new(),
            // B5: Assume storage is NOT durable until host explicitly confirms it.
            storage_persisted: false,
            session_expired: false,
            pending_snapshot: false,
            has_installed_snapshot: committed_lsn > 0,
            continuation_needed: false,
            recovery_branch_saved: false,
            inbound: InboundSequencer::new(StreamDirection::ServerToClient),
            outbound: OutboundSequencer::new(),
            heartbeat_ms: u64::from(HEARTBEAT_INTERVAL_MS),
            last_activity_ms: 0,
            pending_ping_nonce: None,
            missed_heartbeats: 0,
            next_ping_nonce: 1,
        }
    }

    pub fn state(&self) -> SyncState {
        self.state
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn committed_lsn(&self) -> u64 {
        self.committed_lsn
    }

    /// Record whether browser storage is durably persisted (`navigator.storage.persisted()`
    /// with OPFS). When `false` (e.g., private/ephemeral windows), local-only edits report
    /// `SavedInSessionOnly` instead of plain `SavedOnDevice`.
    pub fn set_storage_persisted(&mut self, persisted: bool) {
        self.storage_persisted = persisted;
    }

    /// D8: Single host durability confirmation API.
    ///
    /// Confirms that the host durably persisted a previously delivered update at `lsn`,
    /// advances `committed_lsn`, prunes matching `pending_ops`/`acked_ops`, and returns ALL
    /// resulting outbound actions — including any deferred continuation `NEED(MissingTail)`
    /// from the durable `committed_lsn` once in-flight deliveries drain, plus the updated
    /// status `Notice`.
    pub fn confirm_update_persisted(
        &mut self,
        lsn: u64,
    ) -> Result<Vec<WorkerBridgeOutput>, WireErrorCode> {
        if lsn != self.committed_lsn + 1 {
            return Err(WireErrorCode::InvalidFrame);
        }
        let Some((op_id, digest, intent_json)) = self.in_flight_deliveries.remove(&lsn) else {
            return Err(WireErrorCode::InvalidFrame);
        };
        self.committed_lsn = lsn;
        self.has_installed_snapshot = true;
        // E3: Track node deletions/creations from committed intent JSON.
        let (deleted_ids, created_ids, _) = scan_intent_json_entities(&intent_json);
        for id in created_ids {
            self.deleted_targets.remove(&id);
        }
        for id in deleted_ids {
            self.deleted_targets.insert(id);
        }
        let mut was_local = false;
        if self.pending_ops.get(&op_id) == Some(&digest) {
            self.pending_ops.remove(&op_id);
            was_local = true;
        }
        if self.acked_ops.remove(&op_id).is_some() {
            was_local = true;
        }
        let mut outputs = Vec::new();
        if was_local {
            if let Some(targets) = self.local_op_targets.remove(&op_id) {
                if targets.iter().any(|t| self.deleted_targets.contains(t)) {
                    self.shadowed_recovery_ops.insert(op_id);
                    self.recovery_branch_saved = false;
                    outputs.push(WorkerBridgeOutput::SaveShadowedEditRecovery { op_id, lsn });
                }
            }
        }
        if !self.pending_snapshot
            && self.in_flight_deliveries.is_empty()
            && self.committed_lsn >= self.server_head_lsn
        {
            self.continuation_needed = false;
            self.state = SyncState::Live;
        } else if !self.pending_snapshot
            && self.in_flight_deliveries.is_empty()
            && self.continuation_needed
            && self.committed_lsn < self.server_head_lsn
        {
            self.continuation_needed = false;
            if let Some(frame) = self.encode_need_tail() {
                outputs.push(WorkerBridgeOutput::SendBinary(frame));
            }
        }
        outputs.push(WorkerBridgeOutput::Notice(
            self.notice(self.derive_status_label(), None),
        ));
        Ok(outputs)
    }

    /// Emit a continuation `NEED(MissingTail)` from the durable `committed_lsn` if the worker
    /// still trails `server_head_lsn` and no snapshot or in-flight host writes are pending.
    pub fn poll_catchup_need(&mut self) -> Option<WorkerBridgeOutput> {
        if matches!(
            self.state,
            SyncState::Offline | SyncState::Revoked | SyncState::Recovering
        ) || self.pending_snapshot
            || !self.in_flight_deliveries.is_empty()
            || self.committed_lsn >= self.server_head_lsn
        {
            return None;
        }
        self.continuation_needed = false;
        self.encode_need_tail().map(WorkerBridgeOutput::SendBinary)
    }

    fn encode_need_tail(&mut self) -> Option<Vec<u8>> {
        let seq = self.outbound.next_single().ok()?;
        encode_frame(
            self.doc_id,
            self.epoch.max(1),
            seq,
            &FrameBody::Need(NeedPayload {
                after_lsn: self.committed_lsn,
                vector: Vec::new(),
                reason: NeedReason::MissingTail,
            }),
        )
        .ok()
    }

    /// Report that the host failed to durably persist a delivered update at `lsn`.
    /// Leaves `committed_lsn` and `pending_ops`/`acked_ops` untouched and emits
    /// `NEED(ResyncRequested)` from the last durably confirmed LSN.
    pub fn report_update_persist_failed(&mut self, lsn: u64) -> Vec<WorkerBridgeOutput> {
        self.in_flight_deliveries.retain(|&k, _| k < lsn);
        self.state = SyncState::CatchingUp;
        let mut out = Vec::new();
        if let Ok(seq) = self.outbound.next_single() {
            if let Ok(need) = encode_frame(
                self.doc_id,
                self.epoch.max(1),
                seq,
                &FrameBody::Need(NeedPayload {
                    after_lsn: self.committed_lsn,
                    vector: Vec::new(),
                    reason: NeedReason::ResyncRequested,
                }),
            ) {
                out.push(WorkerBridgeOutput::SendBinary(need));
            }
        }
        out.push(WorkerBridgeOutput::Notice(self.notice(
            self.derive_status_label(),
            Some(WireErrorCode::Unavailable),
        )));
        out
    }

    /// Record a locally persisted outbox edit so `WELCOME` / `ACK` never prematurely
    /// claim `Synced` before the edit is confirmed committed.
    pub fn track_local_pending_op(&mut self, op_id: OperationId, digest: Digest) {
        self.pending_ops.insert(op_id, digest);
    }

    /// Record a locally persisted outbox edit together with its content target entities (E3).
    pub fn track_local_pending_op_with_targets(
        &mut self,
        op_id: OperationId,
        digest: Digest,
        targets: Vec<EntityId>,
    ) {
        self.pending_ops.insert(op_id, digest);
        if !targets.is_empty() {
            self.local_op_targets.insert(op_id, targets);
        }
    }

    /// E3: Report from the host engine that an accepted local edit targeted a node that is
    /// no longer visible in the projected document (e.g. after a compacted snapshot install).
    /// Transitions status away from plain `Synced` and instructs the host to preserve it in a
    /// durable recovery branch.
    pub fn report_shadowed_local_edit(
        &mut self,
        op_id: OperationId,
        lsn: u64,
    ) -> Vec<WorkerBridgeOutput> {
        self.shadowed_recovery_ops.insert(op_id);
        self.recovery_branch_saved = false;
        vec![
            WorkerBridgeOutput::SaveShadowedEditRecovery { op_id, lsn },
            WorkerBridgeOutput::Notice(self.notice(self.derive_status_label(), None)),
        ]
    }

    /// Dismiss reviewed shadowed-edit / recovery-branch notifications once the user has
    /// reapplied or saved a separate copy.
    pub fn dismiss_recovery_branch(&mut self) -> WorkerBridgeNotice {
        self.shadowed_recovery_ops.clear();
        self.recovery_branch_saved = false;
        if self.state == SyncState::Recovering {
            self.state = if self.committed_lsn < self.server_head_lsn {
                SyncState::CatchingUp
            } else {
                SyncState::Live
            };
        }
        self.notice(self.derive_status_label(), None)
    }

    /// Clear rejected operations after the user has reviewed them.
    pub fn clear_rejected_ops(&mut self) -> WorkerBridgeNotice {
        self.rejected_ops.clear();
        self.notice(self.derive_status_label(), None)
    }

    /// Mark that the recovery branch for an epoch `RESET` or E3 shadowed edit has been durably saved.
    pub fn mark_recovery_branch_saved(&mut self) -> WorkerBridgeNotice {
        self.recovery_branch_saved = true;
        self.notice(self.derive_status_label(), None)
    }

    /// E4: Mark that a fetched verified snapshot has been installed at `at_lsn`.
    /// Settles every previously ACKed operation with `ack_lsn <= committed_lsn`, emits
    /// `PruneOutboxOp` instructions to the host so the browser outbox is durably pruned,
    /// checks E3 shadowed targets, and emits the updated status `Notice`.
    pub fn mark_snapshot_installed(&mut self, at_lsn: u64) -> Vec<WorkerBridgeOutput> {
        self.pending_snapshot = false;
        self.has_installed_snapshot = true;
        self.committed_lsn = self.committed_lsn.max(at_lsn);

        let covered: Vec<(OperationId, u64)> = self
            .acked_ops
            .iter()
            .filter(|(_, &ack_lsn)| ack_lsn <= self.committed_lsn)
            .map(|(&op_id, &ack_lsn)| (op_id, ack_lsn))
            .collect();
        let mut outputs = Vec::new();
        for (op_id, ack_lsn) in covered {
            self.acked_ops.remove(&op_id);
            if let Some(targets) = self.local_op_targets.remove(&op_id) {
                if targets.iter().any(|t| self.deleted_targets.contains(t)) {
                    self.shadowed_recovery_ops.insert(op_id);
                    self.recovery_branch_saved = false;
                    outputs.push(WorkerBridgeOutput::SaveShadowedEditRecovery {
                        op_id,
                        lsn: ack_lsn,
                    });
                }
            }
            outputs.push(WorkerBridgeOutput::PruneOutboxOp {
                op_id,
                lsn: ack_lsn,
            });
        }

        if self.committed_lsn >= self.server_head_lsn {
            self.continuation_needed = false;
            self.state = SyncState::Live;
        } else if self.continuation_needed && self.in_flight_deliveries.is_empty() {
            self.continuation_needed = false;
            if let Some(frame) = self.encode_need_tail() {
                outputs.push(WorkerBridgeOutput::SendBinary(frame));
            }
        }
        outputs.push(WorkerBridgeOutput::Notice(
            self.notice(self.derive_status_label(), None),
        ));
        outputs
    }

    /// B7: Complete an atomic epoch reset ONLY after the host durably saved the recovery
    /// branch and installed the new epoch checkpoint + fresh peer.
    pub fn complete_epoch_reset(
        &mut self,
        new_epoch: u32,
        new_floor_lsn: u64,
        new_peer: PeerId,
    ) -> WorkerBridgeNotice {
        self.epoch = new_epoch;
        self.peer = new_peer;
        self.committed_lsn = new_floor_lsn;
        self.server_head_lsn = new_floor_lsn;
        self.pending_ops.clear();
        self.acked_ops.clear();
        self.in_flight_deliveries.clear();
        self.local_op_targets.clear();
        self.deleted_targets.clear();
        self.shadowed_recovery_ops.clear();
        self.pending_snapshot = false;
        self.has_installed_snapshot = true;
        self.continuation_needed = false;
        self.recovery_branch_saved = true;
        self.state = SyncState::Recovering;
        self.notice(self.derive_status_label(), None)
    }

    /// Truthful status label derived strictly from current durable + wire state.
    pub fn derive_status_label(&self) -> SyncStatusLabel {
        if self.state == SyncState::Revoked {
            return SyncStatusLabel::AccessRevoked;
        }
        if self.session_expired {
            return SyncStatusLabel::SessionExpired;
        }
        if self.state == SyncState::Recovering || !self.shadowed_recovery_ops.is_empty() {
            return if self.recovery_branch_saved {
                SyncStatusLabel::RecoveryBranchReady
            } else {
                SyncStatusLabel::EpochResetPending
            };
        }
        if !self.rejected_ops.is_empty() {
            return SyncStatusLabel::EditRejected;
        }
        // B5: Unconfirmed incoming updates or in-flight snapshots MUST report CatchingUp,
        // NEVER SavedOnDevice or Synced!
        if !self.in_flight_deliveries.is_empty() || self.pending_snapshot {
            return SyncStatusLabel::CatchingUp;
        }
        let local_label = if self.storage_persisted {
            SyncStatusLabel::SavedOnDevice
        } else {
            SyncStatusLabel::SavedInSessionOnly
        };
        if !self.pending_ops.is_empty() || !self.acked_ops.is_empty() {
            return local_label;
        }
        if self.state == SyncState::CatchingUp || self.committed_lsn < self.server_head_lsn {
            return SyncStatusLabel::CatchingUp;
        }
        if self.state == SyncState::Live {
            return SyncStatusLabel::Synced;
        }
        local_label
    }

    /// Encode a `HELLO` frame starting a new `maktab.collab.v1` connection.
    pub fn start_session(
        &mut self,
        hello: HelloPayload,
        now_ms: u64,
        discovery_zero_epoch: bool,
    ) -> Result<Vec<u8>, WireErrorCode> {
        self.inbound = InboundSequencer::new(StreamDirection::ServerToClient);
        self.outbound = OutboundSequencer::new();
        self.in_flight_deliveries.clear();
        self.session_expired = false;
        self.pending_snapshot = false;
        self.continuation_needed = false;
        self.last_activity_ms = now_ms;
        self.pending_ping_nonce = None;
        self.missed_heartbeats = 0;
        self.state = SyncState::Negotiating;
        let seq = self
            .outbound
            .next_single()
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        // B7: Discovery epoch=0 is ONLY allowed for genuinely fresh journals with no local
        // unsent/acked edits and no installed state, matching SDK C5.
        let is_genuinely_new = self.committed_lsn == 0
            && !self.has_installed_snapshot
            && self.pending_ops.is_empty()
            && self.acked_ops.is_empty();
        let wire_epoch = if discovery_zero_epoch && is_genuinely_new {
            0
        } else {
            self.epoch
        };
        let frame = encode_frame(self.doc_id, wire_epoch, seq, &FrameBody::Hello(hello))
            .map_err(|_| WireErrorCode::InvalidFrame)?;
        tracing::info!(
            name: "ws.negotiate",
            epoch = u64::from(wire_epoch),
            lsn = self.committed_lsn,
            byte_count = frame.len() as u64,
            outcome = "imported",
            reason = "none",
        );
        Ok(frame)
    }

    /// Encode a non-interleaved `(OFFER, UPDATE)` binary frame pair for a local edit and
    /// register its `(op_id, sha256)` for strict ACK & echo verification.
    pub fn encode_offer_pair(
        &mut self,
        offer: OfferMetadata,
        raw: Vec<u8>,
    ) -> Result<(Vec<u8>, Vec<u8>), WireErrorCode> {
        if offer.peer != self.peer || !offer.is_valid_client_offer() {
            return Err(WireErrorCode::ForeignClientId);
        }
        let op_id = offer.op_id;
        let digest = offer.sha256;
        let (_, _, targets) = scan_intent_json_entities(&offer.intent_json);
        let (o_seq, u_seq) = self
            .outbound
            .next_pair()
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let offer_bytes = encode_frame(self.doc_id, self.epoch, o_seq, &FrameBody::Offer(offer))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let update_bytes = encode_frame(self.doc_id, self.epoch, u_seq, &FrameBody::Update(raw))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        self.pending_ops.insert(op_id, digest);
        if !targets.is_empty() {
            self.local_op_targets.insert(op_id, targets);
        }
        Ok((offer_bytes, update_bytes))
    }

    /// Process one raw binary WebSocket message from the home-region server.
    pub fn on_binary_message(&mut self, bytes: &[u8], now_ms: u64) -> Vec<WorkerBridgeOutput> {
        self.last_activity_ms = now_ms;
        let frame: WireFrame = match decode_frame(bytes, Some(self.doc_id)) {
            Ok(f) => f,
            Err(_) => {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::CorruptLocalJournal,
                        Some(WireErrorCode::InvalidFrame),
                    )),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        };

        let event = match self.inbound.accept(frame, sha256_array) {
            Ok(ev) => ev,
            Err(_) => {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::CorruptLocalJournal,
                        Some(WireErrorCode::InvalidFrame),
                    )),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        };

        match event {
            InboundEvent::OfferReserved { .. } => Vec::new(),
            InboundEvent::PairReady(pair) => {
                let Some(lsn) = pair.offer.lsn else {
                    return vec![WorkerBridgeOutput::CloseSocket { retryable: true }];
                };
                self.server_head_lsn = self.server_head_lsn.max(lsn);
                let expected_cursor = self
                    .in_flight_deliveries
                    .keys()
                    .next_back()
                    .copied()
                    .unwrap_or(self.committed_lsn);
                if lsn <= expected_cursor {
                    return Vec::new();
                }
                if lsn != expected_cursor + 1 {
                    if let Ok(seq) = self.outbound.next_single() {
                        if let Ok(need) = encode_frame(
                            self.doc_id,
                            self.epoch.max(1),
                            seq,
                            &FrameBody::Need(NeedPayload {
                                after_lsn: self.committed_lsn,
                                vector: Vec::new(),
                                reason: NeedReason::MissingTail,
                            }),
                        ) {
                            return vec![WorkerBridgeOutput::SendBinary(need)];
                        }
                    }
                    return vec![WorkerBridgeOutput::CloseSocket { retryable: true }];
                }
                // Do NOT advance `committed_lsn`, drop pending ops, or emit `Synced` until
                // the host explicitly confirms durable storage via `confirm_update_persisted(lsn)`.
                self.in_flight_deliveries.insert(
                    lsn,
                    (
                        pair.offer.op_id,
                        pair.offer.sha256,
                        pair.offer.intent_json.clone(),
                    ),
                );
                let label = self.derive_status_label();
                vec![
                    WorkerBridgeOutput::DeliverUpdate {
                        offer: pair.offer,
                        raw: pair.raw,
                    },
                    WorkerBridgeOutput::Notice(self.notice(label, None)),
                ]
            }
            InboundEvent::Control(ctrl) => self.handle_control(ctrl.header, ctrl.body),
        }
    }

    /// Advance heartbeat timer; sends `PING` every 10 s and closes after 3 missed `PONG`s.
    pub fn on_timer(&mut self, now_ms: u64) -> Vec<WorkerBridgeOutput> {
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
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(SyncStatusLabel::Reconnecting, None)),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        }
        let nonce = self.next_ping_nonce;
        self.next_ping_nonce = self.next_ping_nonce.saturating_add(1);
        self.pending_ping_nonce = Some(nonce);
        match self.outbound.next_single().and_then(|seq| {
            encode_frame(
                self.doc_id,
                self.epoch.max(1),
                seq,
                &FrameBody::Ping(PingPongPayload { nonce }),
            )
        }) {
            Ok(bytes) => vec![WorkerBridgeOutput::SendBinary(bytes)],
            Err(_) => {
                self.state = SyncState::Offline;
                vec![WorkerBridgeOutput::CloseSocket { retryable: true }]
            }
        }
    }

    fn handle_control(&mut self, header: FrameHeader, body: FrameBody) -> Vec<WorkerBridgeOutput> {
        match body {
            FrameBody::Welcome(w) => {
                // B7: Never silently adopt a newer epoch when local unsent/acked edits or
                // committed state exist — enter Recovering/EpochResetPending matching SDK C5!
                let has_local_state = !self.pending_ops.is_empty()
                    || !self.acked_ops.is_empty()
                    || self.committed_lsn > 0
                    || self.has_installed_snapshot;
                if header.epoch > self.epoch && has_local_state {
                    self.pending_snapshot = true;
                    self.continuation_needed = false;
                    self.recovery_branch_saved = false;
                    self.state = SyncState::Recovering;
                    self.inbound.reset_on_disconnect();
                    self.in_flight_deliveries.clear();
                    return vec![
                        WorkerBridgeOutput::Notice(self.notice(
                            SyncStatusLabel::EpochResetPending,
                            Some(WireErrorCode::StaleEpoch),
                        )),
                        WorkerBridgeOutput::RequestSnapshot {
                            checkpoint_id: uuid::Uuid::nil(),
                            at_lsn: w.floor_lsn,
                        },
                        WorkerBridgeOutput::CloseSocket { retryable: false },
                    ];
                }
                self.epoch = header.epoch.max(self.epoch);
                self.server_head_lsn = w.head_lsn;
                self.heartbeat_ms = u64::from(w.heartbeat_ms);
                self.state = if self.committed_lsn < w.head_lsn {
                    SyncState::CatchingUp
                } else {
                    SyncState::Live
                };
                let label = self.derive_status_label();
                vec![WorkerBridgeOutput::Notice(self.notice(label, None))]
            }
            FrameBody::Ack(ack) => {
                // Verify BOTH `op_id` and `sha256` digest! Never emit `Synced` on an
                // unknown/mismatched ACK or while an unconfirmed future echo is still pending.
                let expected = self.pending_ops.get(&ack.op_id).copied();
                if expected != Some(ack.sha256) {
                    self.inbound.reset_on_disconnect();
                    self.state = SyncState::Offline;
                    return vec![
                        WorkerBridgeOutput::Notice(self.notice(
                            SyncStatusLabel::CorruptLocalJournal,
                            Some(WireErrorCode::InvalidFrame),
                        )),
                        WorkerBridgeOutput::CloseSocket { retryable: true },
                    ];
                }
                self.pending_ops.remove(&ack.op_id);
                self.server_head_lsn = self.server_head_lsn.max(ack.lsn);
                let mut outs = Vec::new();
                if ack.lsn <= self.committed_lsn {
                    // D9: Operation is already covered by our durable committed state (e.g.
                    // lost ACK followed by compaction/snapshot) -> retire immediately and
                    // instruct the host to durably prune it from the outbox!
                    self.acked_ops.remove(&ack.op_id);
                    if let Some(targets) = self.local_op_targets.remove(&ack.op_id) {
                        if targets.iter().any(|t| self.deleted_targets.contains(t)) {
                            self.shadowed_recovery_ops.insert(ack.op_id);
                            self.recovery_branch_saved = false;
                            outs.push(WorkerBridgeOutput::SaveShadowedEditRecovery {
                                op_id: ack.op_id,
                                lsn: ack.lsn,
                            });
                        }
                    }
                    outs.push(WorkerBridgeOutput::PruneOutboxOp {
                        op_id: ack.op_id,
                        lsn: ack.lsn,
                    });
                } else {
                    self.acked_ops.insert(ack.op_id, ack.lsn);
                }
                let label = self.derive_status_label();
                outs.push(WorkerBridgeOutput::Notice(self.notice(label, None)));
                outs
            }
            FrameBody::Snapshot(snap) => {
                self.pending_snapshot = true;
                self.server_head_lsn = self.server_head_lsn.max(snap.at_lsn);
                self.state = SyncState::CatchingUp;
                vec![WorkerBridgeOutput::RequestSnapshot {
                    checkpoint_id: snap.checkpoint_id,
                    at_lsn: snap.at_lsn,
                }]
            }
            FrameBody::Reset(reset) => {
                // B7: Keep `self.epoch` at the old epoch when local unsent/acked edits exist
                // until `complete_epoch_reset()` confirms the recovery branch is saved!
                if self.pending_ops.is_empty() && self.acked_ops.is_empty() {
                    self.epoch = reset.current_epoch;
                }
                self.pending_snapshot = true;
                self.continuation_needed = false;
                self.recovery_branch_saved = false;
                self.state = SyncState::Recovering;
                // Do NOT say `RecoveryBranchReady` before the branch is actually saved!
                vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::EpochResetPending,
                        Some(WireErrorCode::StaleEpoch),
                    )),
                    WorkerBridgeOutput::RequestSnapshot {
                        checkpoint_id: reset.checkpoint_id,
                        at_lsn: reset.floor_lsn,
                    },
                ]
            }
            FrameBody::Error(err) => {
                if err.code == WireErrorCode::SessionExpired {
                    self.session_expired = true;
                    self.state = SyncState::Offline;
                    self.inbound.reset_on_disconnect();
                    self.in_flight_deliveries.clear();
                    return vec![
                        WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::SessionExpired, Some(err.code)),
                        ),
                        WorkerBridgeOutput::CloseSocket { retryable: true },
                    ];
                }
                if err.code == WireErrorCode::Revoked {
                    self.state = SyncState::Revoked;
                    self.inbound.reset_on_disconnect();
                    return vec![
                        WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::AccessRevoked, Some(err.code)),
                        ),
                        WorkerBridgeOutput::CloseSocket { retryable: false },
                    ];
                }
                if matches!(
                    err.code,
                    WireErrorCode::Denied
                        | WireErrorCode::Protected
                        | WireErrorCode::StaleEpoch
                        | WireErrorCode::DuplicateConflict
                        | WireErrorCode::BudgetExceeded
                        | WireErrorCode::InvalidFrame
                        | WireErrorCode::CorruptCheckpoint
                ) {
                    let mut outs = Vec::new();
                    if let Some(op_id) = err.op_id {
                        self.pending_ops.remove(&op_id);
                        self.acked_ops.remove(&op_id);
                        self.local_op_targets.remove(&op_id);
                        self.rejected_ops.insert(op_id);
                        outs.push(WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::EditRejected, Some(err.code)),
                        ));
                        outs.push(WorkerBridgeOutput::IsolateOutboxOp {
                            op_id,
                            code: err.code,
                        });
                    } else {
                        outs.push(WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::EditRejected, Some(err.code)),
                        ));
                    }
                    return outs;
                }
                let label = self.derive_status_label();
                vec![WorkerBridgeOutput::Notice(
                    self.notice(label, Some(err.code)),
                )]
            }
            FrameBody::Ping(p) => match self.outbound.next_single().and_then(|seq| {
                encode_frame(self.doc_id, self.epoch.max(1), seq, &FrameBody::Pong(p))
            }) {
                Ok(bytes) => vec![WorkerBridgeOutput::SendBinary(bytes)],
                Err(_) => vec![WorkerBridgeOutput::CloseSocket { retryable: true }],
            },
            FrameBody::Pong(p) => {
                if self.pending_ping_nonce == Some(p.nonce) {
                    self.pending_ping_nonce = None;
                    self.missed_heartbeats = 0;
                }
                Vec::new()
            }
            FrameBody::Need(need) => {
                // B6: Handle server continuation NEED during paged replay by requesting the next
                // page strictly from our durable `committed_lsn` (immediately if no in-flight
                // host writes are pending, or as soon as `confirm_update_persisted_outputs` drains).
                self.server_head_lsn = self.server_head_lsn.max(need.after_lsn);
                if need.after_lsn > self.committed_lsn {
                    self.state = SyncState::CatchingUp;
                    if self.pending_snapshot {
                        return Vec::new();
                    }
                    if !self.in_flight_deliveries.is_empty() {
                        self.continuation_needed = true;
                        return Vec::new();
                    }
                    self.continuation_needed = false;
                    if let Some(frame) = self.encode_need_tail() {
                        return vec![WorkerBridgeOutput::SendBinary(frame)];
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn notice(
        &self,
        label: SyncStatusLabel,
        error_code: Option<WireErrorCode>,
    ) -> WorkerBridgeNotice {
        WorkerBridgeNotice {
            state: self.state,
            status_en: label.text(Locale::En),
            status_ar: label.text(Locale::Ar),
            epoch: self.epoch,
            head_lsn: self.committed_lsn,
            error_code,
        }
    }
}

fn sha256_array(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Zero-dependency scanner over canonical `Intent` JSON (`#[serde(tag = "kind", rename_all = "snake_case")]`)
/// returning `(deleted_nodes, created_nodes, content_target_nodes)` so `maktab-wasm` stays
/// free of `serde_json` in wasm32 builds while detecting E3 shadowed edits automatically.
fn scan_intent_json_entities(json: &[u8]) -> (Vec<EntityId>, Vec<EntityId>, Vec<EntityId>) {
    let Ok(s) = core::str::from_utf8(json) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut deleted = Vec::new();
    let mut created = Vec::new();
    let mut targets = Vec::new();
    let mut rest = s;
    while let Some(pos) = rest.find("\"kind\"") {
        let after_key = &rest[pos + 6..];
        let Some(colon) = after_key.find(':') else {
            break;
        };
        let after_colon = after_key[colon + 1..].trim_start();
        let Some(after_quote) = after_colon.strip_prefix('"') else {
            rest = after_colon;
            continue;
        };
        let Some(end_quote) = after_quote.find('"') else {
            break;
        };
        let kind = &after_quote[..end_quote];
        let after_kind = &after_quote[end_quote + 1..];
        let segment = match after_kind.find("\"kind\"") {
            Some(next) => &after_kind[..next],
            None => after_kind,
        };
        match kind {
            "delete_node" => {
                if let Some(id) = extract_json_uuid_field(segment, "\"id\"") {
                    if !deleted.contains(&id) {
                        deleted.push(id);
                    }
                }
            }
            "create_node" => {
                if let Some(id) = extract_json_uuid_field(segment, "\"id\"") {
                    if !created.contains(&id) {
                        created.push(id);
                    }
                    if extract_json_uuid_field(segment, "\"parent\"").is_some()
                        && !targets.contains(&id)
                    {
                        targets.push(id);
                    }
                }
            }
            "text_insert" | "text_mark" => {
                if let Some(id) = extract_json_uuid_field(segment, "\"target\"") {
                    if !targets.contains(&id) {
                        targets.push(id);
                    }
                }
            }
            "set_attr" | "move_node" => {
                if let Some(id) = extract_json_uuid_field(segment, "\"id\"") {
                    if !targets.contains(&id) {
                        targets.push(id);
                    }
                }
            }
            _ => {}
        }
        rest = after_kind;
    }
    targets.retain(|id| !deleted.contains(id));
    (deleted, created, targets)
}

fn extract_json_uuid_field(segment: &str, field_token: &str) -> Option<EntityId> {
    let pos = segment.find(field_token)?;
    let after = &segment[pos + field_token.len()..];
    let colon = after.find(':')?;
    let val = after[colon + 1..].trim_start();
    let val = val.strip_prefix('"')?;
    let end = val.find('"')?;
    let uuid = uuid::Uuid::parse_str(&val[..end]).ok()?;
    Some(EntityId(uuid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::collab::{
        decode_frame_header, AckPayload, Codec, ErrorPayload, ResetPayload, ResetReason, Stamp,
        WelcomePayload, WireLimits, COLLAB_SCHEMA_VERSION,
    };
    use uuid::Uuid;

    #[test]
    fn wasm_worker_codec_agrees_with_golden_header_and_truthful_status_labels() {
        let doc = DocumentId(Uuid::from_u128(1));
        let golden: [u8; 36] = [
            0x4d, 0x4b, 0x01, 0x04, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02,
            0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x04,
        ];
        let hdr = decode_frame_header(&golden).expect("decode golden header in maktab-wasm");
        assert_eq!(hdr.doc_id, doc);
        assert_eq!(hdr.epoch, 2);
        assert_eq!(hdr.seq, 3);
        assert_eq!(hdr.payload_len, 4);

        let mut bridge = CollabWorkerBridge::new(doc, PeerId(9), 1, 0);
        // B5: Default assumes unpersisted until host explicitly confirms durability.
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::SavedInSessionOnly
        );
        bridge.set_storage_persisted(true);
        // Track a pending offline edit BEFORE connecting: immediate WELCOME must NOT show Synced!
        let op1 = OperationId(Uuid::from_u128(0x0101));
        let raw1 = b"encrypted-update-payload".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

        let hello_bytes = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(9),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1000,
                true,
            )
            .expect("hello");
        assert_eq!(bridge.state(), SyncState::Negotiating);
        assert!(!hello_bytes.is_empty());

        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(77),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 0,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let outs = bridge.on_binary_message(&welcome, 1100);
        assert!(
            matches!(outs.first(), Some(WorkerBridgeOutput::Notice(n)) if n.status_ar == "حُفظ على الجهاز"),
            "WELCOME with pending local edit must stay SavedOnDevice, not Synced"
        );

        // ACK with wrong digest MUST fail closed and never show Synced.
        let bad_ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 1,
                sha256: Digest([0xEE; 32]),
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let bad_outs = bridge.on_binary_message(&bad_ack, 1200);
        assert!(bad_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::CloseSocket { retryable: true })));

        // Reconnect and process valid ACK -> still SavedOnDevice until committed echo arrives!
        let _ = bridge.start_session(
            HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer: PeerId(9),
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            },
            1300,
            false,
        );
        let _ = bridge.on_binary_message(&welcome, 1310);
        let good_ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 1,
                sha256: dig1,
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let ack_outs = bridge.on_binary_message(&good_ack, 1320);
        assert!(
            matches!(ack_outs.first(), Some(WorkerBridgeOutput::Notice(n)) if n.status_en == "Saved on device")
        );

        // Committed echo delivers pair -> NOW truly Synced!
        let mut echo_offer = OfferMetadata::from_parts(
            op1,
            PeerId(9),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            b"{}".to_vec(),
            raw1.len(),
            dig1,
            1,
        )
        .unwrap();
        echo_offer.lsn = Some(1);
        echo_offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(9)));
        let echo_o = encode_frame(doc, 1, 3, &FrameBody::Offer(echo_offer)).unwrap();
        let echo_u = encode_frame(doc, 1, 4, &FrameBody::Update(raw1)).unwrap();
        assert!(bridge.on_binary_message(&echo_o, 1330).is_empty());
        let echo_outs = bridge.on_binary_message(&echo_u, 1331);
        assert!(echo_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })));
        assert_eq!(bridge.committed_lsn(), 0);
        // Host confirms durable journal write -> NOW truly Synced!
        let confirmed_outs = bridge.confirm_update_persisted(1).expect("confirm lsn 1");
        let confirmed = confirmed_outs
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::Notice(n) => Some(n),
                _ => None,
            })
            .expect("notice");
        assert_eq!(confirmed.status_ar, "تمت المزامنة");
        assert_eq!(bridge.committed_lsn(), 1);

        // Rejected edit MUST show EditRejected in EN & AR, NEVER Synced.
        let op2 = OperationId(Uuid::from_u128(0x0202));
        bridge.track_local_pending_op(op2, Digest([0x22; 32]));
        let err_frame = encode_frame(
            doc,
            1,
            5,
            &FrameBody::Error(ErrorPayload {
                op_id: Some(op2),
                code: WireErrorCode::Protected,
                retryable: false,
                policy_rev: Some(2),
            }),
        )
        .unwrap();
        let err_outs = bridge.on_binary_message(&err_frame, 1400);
        assert!(matches!(
            err_outs.first(),
            Some(WorkerBridgeOutput::Notice(n))
                if n.status_en == SyncStatusLabel::EditRejected.text(Locale::En)
                    && n.status_ar == SyncStatusLabel::EditRejected.text(Locale::Ar)
        ));

        // RESET MUST show EpochResetPending BEFORE recovery branch is saved, and
        // RecoveryBranchReady ONLY after `mark_recovery_branch_saved()`.
        let reset_frame = encode_frame(
            doc,
            2,
            6,
            &FrameBody::Reset(ResetPayload {
                reason: ResetReason::ShallowCompaction,
                current_epoch: 2,
                checkpoint_id: Uuid::from_u128(0xCC02),
                floor_lsn: 10,
            }),
        )
        .unwrap();
        let reset_outs = bridge.on_binary_message(&reset_frame, 1500);
        assert!(matches!(
            reset_outs.first(),
            Some(WorkerBridgeOutput::Notice(n))
                if n.status_en == SyncStatusLabel::EpochResetPending.text(Locale::En)
                    && n.status_ar == SyncStatusLabel::EpochResetPending.text(Locale::Ar)
        ));
        let saved_notice = bridge.mark_recovery_branch_saved();
        assert_eq!(
            saved_notice.status_en,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::En)
        );
        assert_eq!(
            saved_notice.status_ar,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::Ar)
        );
    }

    #[test]
    fn c6_worker_bridge_waits_for_host_storage_confirmation_before_advancing_cursor_or_synced() {
        let doc = DocumentId(Uuid::from_u128(0xC601));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(12), 1, 0);
        let op1 = OperationId(Uuid::from_u128(0xC602));
        let raw1 = b"c6-update-bytes".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(12),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xC603),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 0,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);

        let mut offer = OfferMetadata::from_parts(
            op1,
            PeerId(12),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            b"{}".to_vec(),
            raw1.len(),
            dig1,
            1,
        )
        .unwrap();
        offer.lsn = Some(1);
        offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(12)));
        let f_offer = encode_frame(doc, 1, 2, &FrameBody::Offer(offer.clone())).unwrap();
        let f_update = encode_frame(doc, 1, 3, &FrameBody::Update(raw1.clone())).unwrap();

        assert!(bridge.on_binary_message(&f_offer, 1_020).is_empty());
        let outs = bridge.on_binary_message(&f_update, 1_021);
        assert!(
            outs.iter()
                .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })),
            "bridge must hand update to host for durable storage"
        );
        assert_eq!(
            bridge.committed_lsn(),
            0,
            "C6: committed_lsn MUST NOT advance before host confirms durable storage"
        );
        assert!(
            !outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::Notice(n) if n.status_en == SyncStatusLabel::Synced.text(Locale::En)
            )),
            "C6: bridge MUST NOT emit Synced before host confirms durable storage"
        );
        assert_ne!(
            bridge.derive_status_label(),
            SyncStatusLabel::Synced,
            "C6: derive_status_label must NOT report Synced before host confirms persistence"
        );

        // If host persistence fails, cursor stays 0 and bridge emits NEED(ResyncRequested).
        let fail_outs = bridge.report_update_persist_failed(1);
        assert_eq!(bridge.committed_lsn(), 0);
        assert!(fail_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::SendBinary(_))));

        // Re-deliver with next monotonic server sequence numbers and confirm durability ->
        // NOW cursor advances to 1 and status becomes Synced.
        let f_offer_retry = encode_frame(doc, 1, 4, &FrameBody::Offer(offer)).unwrap();
        let f_update_retry = encode_frame(doc, 1, 5, &FrameBody::Update(raw1)).unwrap();
        assert!(bridge.on_binary_message(&f_offer_retry, 1_030).is_empty());
        let retry_outs = bridge.on_binary_message(&f_update_retry, 1_031);
        assert!(retry_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })));
        let synced_outs = bridge
            .confirm_update_persisted(1)
            .expect("host persistence confirmation succeeds");
        let synced = synced_outs
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::Notice(n) => Some(n),
                _ => None,
            })
            .expect("notice");
        assert_eq!(bridge.committed_lsn(), 1);
        assert_eq!(synced.status_en, SyncStatusLabel::Synced.text(Locale::En));
        assert_eq!(synced.status_ar, SyncStatusLabel::Synced.text(Locale::Ar));

        // Unpersisted / private browser session MUST NOT claim plain SavedOnDevice!
        bridge.set_storage_persisted(false);
        bridge.track_local_pending_op(OperationId(Uuid::from_u128(0xC604)), Digest([0x66; 32]));
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::SavedInSessionOnly
        );
        assert_ne!(
            bridge.derive_status_label().text(Locale::En),
            SyncStatusLabel::SavedOnDevice.text(Locale::En)
        );
        assert_ne!(
            bridge.derive_status_label().text(Locale::Ar),
            SyncStatusLabel::SavedOnDevice.text(Locale::Ar)
        );
    }

    #[test]
    fn b5_worker_assumes_not_durable_until_confirmed_and_shows_catching_up_for_unconfirmed_updates()
    {
        let doc = DocumentId(Uuid::from_u128(0xB501));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(55), 1, 0);

        // B5 part 1: fresh bridge MUST assume storage is NOT durable until told!
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::SavedInSessionOnly,
            "B5: fresh worker must NOT assume durable storage before host confirms it"
        );

        // Even after host confirms durable storage, an unconfirmed incoming remote update
        // MUST show CatchingUp (never SavedOnDevice or Synced) until confirm_update_persisted!
        bridge.set_storage_persisted(true);
        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(55),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xB502),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 0,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);
        assert_eq!(bridge.derive_status_label(), SyncStatusLabel::Synced);

        // Remote update arrives at LSN 1, delivered to host but NOT yet durably confirmed.
        let raw = b"remote-b5-update".to_vec();
        let dig = Digest(sha256_array(&raw));
        let mut offer = OfferMetadata::from_parts(
            OperationId(Uuid::from_u128(0xB503)),
            PeerId(99),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            b"{}".to_vec(),
            raw.len(),
            dig,
            1,
        )
        .unwrap();
        offer.lsn = Some(1);
        offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(99)));
        let f_o = encode_frame(doc, 1, 2, &FrameBody::Offer(offer)).unwrap();
        let f_u = encode_frame(doc, 1, 3, &FrameBody::Update(raw)).unwrap();
        assert!(bridge.on_binary_message(&f_o, 1_020).is_empty());
        let outs = bridge.on_binary_message(&f_u, 1_021);
        assert!(
            matches!(
                outs.iter().find_map(|o| match o {
                    WorkerBridgeOutput::Notice(n) => Some(n),
                    _ => None,
                }),
                Some(n) if n.status_en == SyncStatusLabel::CatchingUp.text(Locale::En)
                    && n.status_ar == SyncStatusLabel::CatchingUp.text(Locale::Ar)
            ),
            "B5: unconfirmed incoming update MUST report CatchingUp, not SavedOnDevice! outs={outs:?}"
        );
        assert_eq!(bridge.derive_status_label(), SyncStatusLabel::CatchingUp);

        let confirmed_outs = bridge.confirm_update_persisted(1).unwrap();
        let confirmed = confirmed_outs
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::Notice(n) => Some(n),
                _ => None,
            })
            .expect("notice");
        assert_eq!(
            confirmed.status_en,
            SyncStatusLabel::Synced.text(Locale::En)
        );
        assert_eq!(bridge.committed_lsn(), 1);
    }

    #[test]
    fn b6_worker_paginates_135_updates_via_continuation_need_from_durable_cursor() {
        let doc = DocumentId(Uuid::from_u128(0xB601));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(66), 1, 0);
        bridge.set_storage_persisted(true);
        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(66),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let total_updates: u64 = 135;
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xB602),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: total_updates,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);

        let mut server_seq: u32 = 2;
        let mut send_page = |bridge: &mut CollabWorkerBridge,
                             start_lsn: u64,
                             end_lsn: u64|
         -> Vec<WorkerBridgeOutput> {
            let mut last_outs = Vec::new();
            for lsn in start_lsn..=end_lsn {
                let raw = format!("upd-{lsn}").into_bytes();
                let dig = Digest(sha256_array(&raw));
                let mut offer = OfferMetadata::from_parts(
                    OperationId(Uuid::from_u128(0xB6000 + u128::from(lsn))),
                    PeerId(77),
                    Stamp {
                        codec: Codec::LoroV1,
                        schema: COLLAB_SCHEMA_VERSION,
                        epoch: 1,
                        vector: Vec::new(),
                        frontier: Vec::new(),
                    },
                    b"{}".to_vec(),
                    raw.len(),
                    dig,
                    1,
                )
                .unwrap();
                offer.lsn = Some(lsn);
                offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(77)));
                let fo = encode_frame(doc, 1, server_seq, &FrameBody::Offer(offer)).unwrap();
                server_seq += 1;
                let fu = encode_frame(doc, 1, server_seq, &FrameBody::Update(raw)).unwrap();
                server_seq += 1;
                let _ = bridge.on_binary_message(&fo, 2_000 + lsn);
                let _ = bridge.on_binary_message(&fu, 2_001 + lsn);
                bridge.confirm_update_persisted(lsn).unwrap();
            }
            if end_lsn < total_updates {
                let cont_need = encode_frame(
                    doc,
                    1,
                    server_seq,
                    &FrameBody::Need(NeedPayload {
                        after_lsn: total_updates,
                        vector: Vec::new(),
                        reason: NeedReason::MissingTail,
                    }),
                )
                .unwrap();
                server_seq += 1;
                last_outs = bridge.on_binary_message(&cont_need, 3_000 + end_lsn);
            }
            last_outs
        };

        // Page 1: LSNs 1..=64 + continuation NEED -> bridge MUST emit NEED(after_lsn=64)
        let p1 = send_page(&mut bridge, 1, 64);
        let need1 = p1
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::SendBinary(b) => Some(decode_frame(b, Some(doc)).unwrap()),
                _ => None,
            })
            .expect("B6: worker MUST respond to continuation NEED after page 1 (64 updates)");
        assert!(
            matches!(need1.body, FrameBody::Need(ref n) if n.after_lsn == 64 && n.reason == NeedReason::MissingTail),
            "B6: continuation NEED must request from durable cursor 64, got {:?}",
            need1.body
        );

        // Page 2: LSNs 65..=128 + continuation NEED -> bridge MUST emit NEED(after_lsn=128)
        let p2 = send_page(&mut bridge, 65, 128);
        let need2 = p2
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::SendBinary(b) => Some(decode_frame(b, Some(doc)).unwrap()),
                _ => None,
            })
            .expect("B6: worker MUST respond to continuation NEED after page 2 (128 updates)");
        assert!(
            matches!(need2.body, FrameBody::Need(ref n) if n.after_lsn == 128 && n.reason == NeedReason::MissingTail),
            "B6: continuation NEED must request from durable cursor 128, got {:?}",
            need2.body
        );

        // Page 3: LSNs 129..=135 -> caught up and Synced!
        let _ = send_page(&mut bridge, 129, total_updates);
        assert_eq!(bridge.committed_lsn(), total_updates);
        assert_eq!(bridge.state(), SyncState::Live);
        assert_eq!(bridge.derive_status_label(), SyncStatusLabel::Synced);

        // Also test pipelined async host confirmation: server delivers page 1 (LSNs 1..=64) +
        // continuation NEED BEFORE the host finishes persisting ANY update; bridge must wait until
        // LSN 64 is durably confirmed and THEN emit NEED(after_lsn = 64)!
        let mut async_bridge = CollabWorkerBridge::new(doc, PeerId(67), 1, 0);
        async_bridge.set_storage_persisted(true);
        let _ = async_bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(67),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let _ = async_bridge.on_binary_message(&welcome, 1_010);
        let mut aseq: u32 = 2;
        for lsn in 1..=64u64 {
            let raw = format!("async-upd-{lsn}").into_bytes();
            let dig = Digest(sha256_array(&raw));
            let mut offer = OfferMetadata::from_parts(
                OperationId(Uuid::from_u128(0xB6500 + u128::from(lsn))),
                PeerId(77),
                Stamp {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    epoch: 1,
                    vector: Vec::new(),
                    frontier: Vec::new(),
                },
                b"{}".to_vec(),
                raw.len(),
                dig,
                1,
            )
            .unwrap();
            offer.lsn = Some(lsn);
            offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(77)));
            let fo = encode_frame(doc, 1, aseq, &FrameBody::Offer(offer)).unwrap();
            aseq += 1;
            let fu = encode_frame(doc, 1, aseq, &FrameBody::Update(raw)).unwrap();
            aseq += 1;
            let _ = async_bridge.on_binary_message(&fo, 2_000 + lsn);
            let _ = async_bridge.on_binary_message(&fu, 2_001 + lsn);
        }
        // Continuation NEED arrives while all 64 updates are still awaiting host durability!
        let cont = encode_frame(
            doc,
            1,
            aseq,
            &FrameBody::Need(NeedPayload {
                after_lsn: total_updates,
                vector: Vec::new(),
                reason: NeedReason::MissingTail,
            }),
        )
        .unwrap();
        assert!(
            async_bridge.on_binary_message(&cont, 3_000).is_empty(),
            "B6: must wait for in-flight page durability before emitting continuation NEED"
        );
        assert_eq!(async_bridge.committed_lsn(), 0);
        for lsn in 1..=63u64 {
            let outs = async_bridge.confirm_update_persisted(lsn).unwrap();
            assert!(!outs
                .iter()
                .any(|o| matches!(o, WorkerBridgeOutput::SendBinary(_))));
        }
        let final_outs = async_bridge.confirm_update_persisted(64).unwrap();
        let deferred_need = final_outs
            .iter()
            .find_map(|o| match o {
                WorkerBridgeOutput::SendBinary(b) => Some(decode_frame(b, Some(doc)).unwrap()),
                _ => None,
            })
            .expect("D8/B6: confirm_update_persisted(64) MUST return deferred continuation NEED(after_lsn=64)");
        assert!(matches!(
            deferred_need.body,
            FrameBody::Need(ref n) if n.after_lsn == 64 && n.reason == NeedReason::MissingTail
        ));
    }

    #[test]
    fn b7_worker_blocks_discovery_and_higher_epoch_welcome_when_unsent_edits_exist() {
        let doc = DocumentId(Uuid::from_u128(0xB701));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(77), 1, 0);
        let op1 = OperationId(Uuid::from_u128(0xB702));
        bridge.track_local_pending_op(op1, Digest([0x77; 32]));

        // 1. Even if caller passes discovery_zero_epoch=true, unsent edits MUST send epoch=1, NOT 0!
        let hello_bytes = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(77),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                true,
            )
            .unwrap();
        let hello_frame = decode_frame(&hello_bytes, Some(doc)).unwrap();
        assert_eq!(
            hello_frame.header.epoch, 1,
            "B7: worker with unsent edits must NOT send epoch=0 discovery HELLO"
        );

        // 2. If server answers WELCOME on epoch=2 while epoch-1 edits are unsent, worker MUST NOT
        //    silently adopt epoch 2 — it must enter Recovering / EpochResetPending and keep epoch 1!
        let welcome_e2 = encode_frame(
            doc,
            2,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xB703),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 5,
                floor_lsn: 5,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let outs = bridge.on_binary_message(&welcome_e2, 1_100);
        assert_eq!(
            bridge.epoch(),
            1,
            "B7: worker must NOT silently adopt epoch 2 while epoch-1 edits are unsent"
        );
        assert_eq!(
            bridge.state(),
            SyncState::Recovering,
            "B7: worker must enter Recovering state on higher-epoch WELCOME with unsent edits"
        );
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::EpochResetPending
        );
        assert!(
            outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::Notice(n)
                    if n.error_code == Some(WireErrorCode::StaleEpoch)
                        && n.status_en == SyncStatusLabel::EpochResetPending.text(Locale::En)
                        && n.status_ar == SyncStatusLabel::EpochResetPending.text(Locale::Ar)
            )),
            "B7: worker must emit EpochResetPending notice with StaleEpoch, got {outs:?}"
        );
    }

    #[test]
    fn d9_worker_retires_matching_ack_at_or_below_committed_lsn_immediately() {
        let doc = DocumentId(Uuid::from_u128(0xD901));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(79), 1, 5);
        bridge.set_storage_persisted(true);
        let op1 = OperationId(Uuid::from_u128(0xD902));
        let raw1 = b"d9-payload".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(79),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 5,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xD903),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 5,
                floor_lsn: 5,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);

        // Duplicate ACK at LSN 3 (<= committed_lsn 5) after compaction MUST retire op1 at once!
        let ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 3,
                sha256: dig1,
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let outs = bridge.on_binary_message(&ack, 1_020);
        assert!(
            outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::PruneOutboxOp { op_id, lsn } if *op_id == op1 && *lsn == 3
            )),
            "D9: worker MUST instruct host to durably prune retired op1, outs={outs:?}"
        );
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::Synced,
            "D9: worker MUST retire matching ACK with ack.lsn <= committed_lsn immediately and reach Synced, outs={outs:?}"
        );
    }

    #[test]
    fn review_ack_before_snapshot_retires_matching_ack_at_or_below_committed_lsn_immediately() {
        let doc = DocumentId(Uuid::from_u128(0xE401));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(84), 1, 2);
        bridge.set_storage_persisted(true);
        let op1 = OperationId(Uuid::from_u128(0xE402));
        let raw1 = b"e4-payload".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(84),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 2,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xE403),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 2,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);

        // ACK arrives at LSN 5 BEFORE the snapshot at LSN 6!
        let ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 5,
                sha256: dig1,
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&ack, 1_020);
        assert_eq!(bridge.derive_status_label(), SyncStatusLabel::SavedOnDevice);

        // Server sends SNAPSHOT at LSN 6 covering LSN 5 (after compaction).
        let snap = encode_frame(
            doc,
            1,
            3,
            &FrameBody::Snapshot(maktab_protocol::collab::SnapshotPayload {
                checkpoint_id: Uuid::from_u128(0xE404),
                stamp: maktab_protocol::collab::Stamp {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    epoch: 1,
                    vector: Vec::new(),
                    frontier: Vec::new(),
                },
                at_lsn: 6,
                size: 16,
                digest: Digest([0xE4; 32]),
                pending_digest: None,
                manifest: Digest([0x11; 32]),
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&snap, 1_030);
        let snap_outs = bridge.mark_snapshot_installed(6);
        assert!(
            snap_outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::PruneOutboxOp { op_id, lsn } if *op_id == op1 && *lsn == 5
            )),
            "E4: mark_snapshot_installed(6) MUST emit PruneOutboxOp for ACKed op1 at LSN 5, got {snap_outs:?}"
        );
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::Synced,
            "E4: installing snapshot at LSN 6 MUST settle ACKed op at LSN 5 and reach Synced"
        );
    }

    #[test]
    fn e3_worker_detects_shadowed_edit_on_concurrent_delete_and_never_reports_synced() {
        let doc = DocumentId(Uuid::from_u128(0xE301));
        let p = EntityId(Uuid::from_u128(0xE302));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(83), 1, 1);
        bridge.set_storage_persisted(true);
        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(83),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 1,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xE303),
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 2,
                floor_lsn: 0,
                vector: Vec::new(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let _ = bridge.on_binary_message(&welcome, 1_010);

        let op_local = OperationId(Uuid::from_u128(0xE304));
        let raw_local = b"offline-worker-edit".to_vec();
        let dig_local = Digest(sha256_array(&raw_local));
        let local_intent_json = format!(
            r#"{{"kind":"text_insert","target":"{}","pos":0,"text":"hi"}}"#,
            p.0
        )
        .into_bytes();
        let local_offer = OfferMetadata::from_parts(
            op_local,
            PeerId(83),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            local_intent_json.clone(),
            raw_local.len(),
            dig_local,
            1,
        )
        .unwrap();
        let _ = bridge
            .encode_offer_pair(local_offer, raw_local.clone())
            .unwrap();

        // Remote LSN 2 deletes paragraph `p`.
        let del_raw = b"remote-delete".to_vec();
        let del_dig = Digest(sha256_array(&del_raw));
        let del_intent_json = format!(r#"{{"kind":"delete_node","id":"{}"}}"#, p.0).into_bytes();
        let mut del_offer = OfferMetadata::from_parts(
            OperationId(Uuid::from_u128(0xE305)),
            PeerId(80),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            del_intent_json,
            del_raw.len(),
            del_dig,
            1,
        )
        .unwrap();
        del_offer.lsn = Some(2);
        del_offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(0xE380)));
        let f2a = encode_frame(doc, 1, 2, &FrameBody::Offer(del_offer)).unwrap();
        let f2b = encode_frame(doc, 1, 3, &FrameBody::Update(del_raw)).unwrap();
        let _ = bridge.on_binary_message(&f2a, 1_020);
        let _ = bridge.on_binary_message(&f2b, 1_021);
        let _ = bridge.confirm_update_persisted(2).unwrap();

        // Server accepts & echoes local op at LSN 3.
        let mut echo_offer = OfferMetadata::from_parts(
            op_local,
            PeerId(83),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            local_intent_json,
            raw_local.len(),
            dig_local,
            1,
        )
        .unwrap();
        echo_offer.lsn = Some(3);
        echo_offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(0xE383)));
        let f3a = encode_frame(doc, 1, 4, &FrameBody::Offer(echo_offer)).unwrap();
        let f3b = encode_frame(doc, 1, 5, &FrameBody::Update(raw_local)).unwrap();
        let _ = bridge.on_binary_message(&f3a, 1_030);
        let _ = bridge.on_binary_message(&f3b, 1_031);
        let confirm_outs = bridge.confirm_update_persisted(3).unwrap();
        assert!(
            confirm_outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::SaveShadowedEditRecovery { op_id, lsn }
                    if *op_id == op_local && *lsn == 3
            )),
            "E3: worker MUST emit SaveShadowedEditRecovery for hidden local edit, got {confirm_outs:?}"
        );
        assert_ne!(
            bridge.derive_status_label(),
            SyncStatusLabel::Synced,
            "E3: worker MUST NEVER show plain Synced when an accepted edit was hidden by concurrent delete"
        );
        let notice = bridge.mark_recovery_branch_saved();
        assert_eq!(
            notice.status_en,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::En)
        );
        assert_eq!(
            notice.status_ar,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::Ar)
        );
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::RecoveryBranchReady
        );
        let _ = bridge.dismiss_recovery_branch();
        assert_eq!(bridge.derive_status_label(), SyncStatusLabel::Synced);
    }

    #[test]
    fn worker_terminal_rejections_isolate_op_and_report_edit_rejected() {
        for (idx, code) in [
            WireErrorCode::InvalidFrame,
            WireErrorCode::CorruptCheckpoint,
            WireErrorCode::DuplicateConflict,
            WireErrorCode::BudgetExceeded,
        ]
        .into_iter()
        .enumerate()
        {
            let doc = DocumentId(Uuid::from_u128(0xE500 + idx as u128));
            let mut bridge = CollabWorkerBridge::new(doc, PeerId(85 + idx as u64), 1, 0);
            bridge.set_storage_persisted(true);
            let op_id = OperationId(Uuid::from_u128(0xE550 + idx as u128));
            bridge.track_local_pending_op(op_id, Digest([0xAB; 32]));
            let _ = bridge
                .start_session(
                    HelloPayload {
                        codec: Codec::LoroV1,
                        schema: COLLAB_SCHEMA_VERSION,
                        peer: PeerId(85 + idx as u64),
                        vector: Vec::new(),
                        frontier: Vec::new(),
                        last_lsn: 0,
                        generation: 1,
                        capabilities: 1,
                    },
                    1_000,
                    false,
                )
                .unwrap();
            let err_frame = encode_frame(
                doc,
                1,
                1,
                &FrameBody::Error(ErrorPayload {
                    code,
                    op_id: Some(op_id),
                    retryable: false,
                    policy_rev: Some(1),
                }),
            )
            .unwrap();
            let outs = bridge.on_binary_message(&err_frame, 1_010);
            assert!(
                matches!(
                    outs.first(),
                    Some(WorkerBridgeOutput::Notice(n))
                        if n.status_en == SyncStatusLabel::EditRejected.text(Locale::En)
                            && n.status_ar == SyncStatusLabel::EditRejected.text(Locale::Ar)
                ),
                "terminal rejection {code:?} MUST emit EditRejected notice, got {outs:?}"
            );
            assert!(
                outs.iter().any(|o| matches!(
                    o,
                    WorkerBridgeOutput::IsolateOutboxOp { op_id: id, code: c }
                        if *id == op_id && *c == code
                )),
                "terminal rejection {code:?} MUST emit IsolateOutboxOp for host recovery, got {outs:?}"
            );
            assert_eq!(bridge.derive_status_label(), SyncStatusLabel::EditRejected);
            assert!(
                !bridge.pending_ops.contains_key(&op_id),
                "terminal rejection {code:?} MUST remove op from pending_ops"
            );
        }
    }
}
