//! Client synchronization state machine separating the durable committed mirror from
//! speculative local edits (`S05-02`).
//!
//! - Startup restores committed checkpoint -> pending sidecar -> contiguous remote tail ->
//!   speculative local outbox in exact order.
//! - Damage to the document's own checkpoint or journal surfaces an error (never hidden).
//! - Remote updates are pre-validated in a disposable engine BEFORE persisting, advancing
//!   `committed_lsn`, or pruning matching local outbox entries. Failed imports leave local
//!   state intact and emit `NEED(ResyncRequested)` from the last applied LSN.
//! - Snapshot installation enforces an install barrier: later pairs arriving during fetch
//!   are buffered, replayed onto the restored snapshot, and published atomically together
//!   with the cursor; stale snapshot completions are rejected.
//! - Truthful `SaveStatus` derived strictly from durable state (`SavedOnDevice`, `Synced`,
//!   `EditRejected`, `RecoveryPending`, `RecoveryRequired`, `UnsavedQuotaFull`, `Revoked`).
//! - On `RESET`, saves the full recovery branch and switches epoch/checkpoint/peer/outbox
//!   in ONE atomic journal transaction (`commit_epoch_reset_atomic`).
//! - On `NEED(MissingBase)`, catches up or moves un-baseable pre-compaction outbox entries
//!   into an encrypted recovery branch so offline edits never stall forever.

use crate::collab::recovery::{
    build_recovery_branch_record, guard_no_prefloor_import, ReceiptLookup, ReceiptReconciler,
};
use crate::journal::{
    CommittedRemoteRow, JournalError, JournalScope, OfflineJournal, OutboxEntry, OutboxState,
    RecoveryBranchRecord,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::identity::{mint_op_id, PeerLease, PeerRegistry};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_collab::undo::derive_typed_intent_from_engines;
use maktab_collab::verify::{
    loro_update_covered_by_stamp, yrs_update_adds_delete_ranges, yrs_update_covered_by_checkpoint,
    yrs_update_is_superseded_pure_delete,
};
use maktab_protocol::collab::{
    decode_frame, encode_frame, validate_offer_server_broadcast_budget, AckPayload, ActionSource,
    Batch, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest, EntityId, FrameBody,
    HelloPayload, InboundEvent, InboundSequencer, Intent, LocalOrigin, NeedPayload, NeedReason,
    OfferMetadata, OutboundSequencer, PeerId, PingPongPayload, PresencePayload, ResetPayload,
    ResetReason, SnapshotPayload, Stamp, StreamDirection, SyncState, SyncStatusLabel,
    UndoBlockReason, WireErrorCode, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES,
    MAX_UPDATE_FRAME_BYTES, RECONNECT_BASE_MS, RECONNECT_MAX_MS,
};
use maktab_protocol::{DocumentRole, OperationId};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

const MAX_BUFFERED_SNAPSHOT_PAIRS: usize = 512;
const MAX_BUFFERED_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRACKED_RECENT_LOCAL_EDITS: usize = 256;

#[derive(Clone, Debug)]
struct TrackedLocalEdit {
    entry: OutboxEntry,
    post_clock: u64,
    targets: Vec<EntityId>,
}

const MAX_POST_DIVERGE_REPLAY_EVENTS: usize = 128;

#[derive(Clone, Debug)]
enum PostDivergeEvent {
    Local { origin: LocalOrigin, intent: Intent },
    Remote { raw: Vec<u8> },
    Snapshot { cp: Checkpoint },
}

/// User-facing durability/sync status with explicit EN/AR distinction between
/// "Saved on device / حُفظ على الجهاز", "Synced / تمت المزامنة", rejected edits,
/// and pending vs saved recovery branches.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveStatus {
    UnsavedQuotaFull,
    SavedOnDevice,
    Synced,
    EditRejected,
    RecoveryPending,
    RecoveryRequired,
    SessionExpired,
    Revoked,
}

impl SaveStatus {
    pub const fn label(self) -> SyncStatusLabel {
        match self {
            Self::UnsavedQuotaFull => SyncStatusLabel::UnsavedQuotaFull,
            Self::SavedOnDevice => SyncStatusLabel::SavedOnDevice,
            Self::Synced => SyncStatusLabel::Synced,
            Self::EditRejected => SyncStatusLabel::EditRejected,
            Self::RecoveryPending => SyncStatusLabel::EpochResetPending,
            Self::RecoveryRequired => SyncStatusLabel::RecoveryBranchReady,
            Self::SessionExpired => SyncStatusLabel::SessionExpired,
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

#[derive(Clone, Debug)]
struct BufferedSnapshotPair {
    epoch: u32,
    op_id: OperationId,
    raw: Vec<u8>,
    sha256: Digest,
}

struct UnavailableReconciler;
impl ReceiptReconciler for UnavailableReconciler {
    fn lookup_receipt(&self, _op_id: OperationId, _old_epoch: u32) -> ReceiptLookup {
        ReceiptLookup::Unavailable
    }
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
    /// B9: Dedicated CRDT undo/redo oracle that merges remote edits and compacted snapshots via
    /// `import` (never `restore`), preserving per-actor undo/redo history across remote edits,
    /// reconnects, and full compaction.
    undo_oracle: Box<dyn CollabEngine>,
    /// D4: Tracks whether `undo_oracle` has applied every committed/local mutation cleanly.
    /// Whenever an import/snapshot merge into `undo_oracle` fails or falls behind `live_engine`,
    /// this becomes `false` and undo/redo MUST refuse instead of risking deleting remote work.
    undo_oracle_synced: bool,
    /// Tracks whether `undo_oracle`'s local peer clock lineage has diverged from `live_engine`
    /// (which occurs once an undo/redo commits native undo ops on `undo_oracle` vs typed ops on
    /// `live_engine`).
    undo_oracle_clock_diverged: bool,
    /// Operation IDs already applied locally to `undo_oracle` (ordinary local edits, reapplied
    /// recovery edits, and typed undo/redo batches) so their echoed remote pairs are NEVER
    /// re-imported into `undo_oracle` (preventing local-peer clock collisions after an undo).
    undo_applied_local_op_ids: BTreeSet<OperationId>,
    /// Tracks whether `undo_oracle` currently holds at least one local undoable step.
    undo_oracle_has_history: bool,
    /// Set whenever a forced clock-divergence resync discarded non-empty local undo history so
    /// callers/UI are told explicitly (`JournalError::UndoHistoryCleared`) rather than silently
    /// losing history.
    undo_history_cleared: bool,
    /// Bounded replay checkpoint + event log captured from `live_engine` whenever an undo/redo
    /// diverges `undo_oracle`'s clocks, so a subsequent forced resync preserves every local edit
    /// made AFTER the divergence on `undo_oracle`'s undo stack at exact `live_engine` clocks!
    post_diverge_replay: Option<(Checkpoint, Vec<PostDivergeEvent>)>,
    committed_lsn: u64,
    server_head_lsn: u64,
    floor_lsn: u64,
    acl_generation: u64,
    policy_rev: u64,
    outbox: Vec<OutboxEntry>,
    next_local_seq: u64,
    state: SyncState,
    quota_exhausted: bool,
    revoked: bool,
    session_expired: bool,
    recovery_saved: bool,
    /// E3: Set when an accepted local edit's target node became invisible due to a concurrent
    /// delete and was preserved in an encrypted recovery branch; prevents plain `Synced`.
    has_unreviewed_recovery: bool,
    /// Pre-delete committed checkpoints captured when a remote delete removes a node targeted
    /// by an active outbox entry (used to build a viewable recovery branch once accepted).
    shadowed_base_checkpoints: BTreeMap<OperationId, Checkpoint>,
    /// Recently settled local content-adding edits, used to detect Order-2 concurrent deletes
    /// whose `offer.base` did not include our local edit clock.
    recent_local_edits: VecDeque<TrackedLocalEdit>,
    /// Digests of updates already committed by this client on the current epoch, used to ensure
    /// a replayed Yrs pure-delete update is NEVER retired as a concurrent delete.
    committed_local_delete_digests: BTreeSet<Digest>,
    pending_snapshot: Option<SnapshotPayload>,
    buffered_during_snapshot: BTreeMap<u64, BufferedSnapshotPair>,
    buffered_snapshot_bytes: usize,
    inbound: InboundSequencer,
    outbound: OutboundSequencer,
    heartbeat_ms: u64,
    last_activity_ms: u64,
    pending_ping_nonce: Option<u64>,
    latest_presence: Option<PresencePayload>,
    missed_heartbeats: u8,
    next_ping_nonce: u64,
    dropped_remote_changes: u64,
    last_recovery_branch: Option<RecoveryBranchRecord>,
    next_recovery_seq: u64,
    used_recovery_branch_ids: BTreeSet<Uuid>,
    has_installed_snapshot: bool,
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
    /// or live process holds it). Damage to the document's own checkpoint or journal returns
    /// an error.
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
        let mut stored_lsn = 0u64;
        let mut checkpoint_lsn = 0u64;
        let mut outbox = Vec::new();
        let mut remote_tail = Vec::new();
        let mut committed_cp = None;
        let mut revoked = false;

        if let Some(doc) = loaded {
            if doc.revoked {
                revoked = true;
            }
            epoch = doc.epoch.max(1);
            stored_lsn = doc.committed_lsn;
            if doc.committed_checkpoint.is_some() {
                checkpoint_lsn = doc.checkpoint_lsn.ok_or(JournalError::CorruptStorage)?;
            }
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

        // 2. Replay contiguous remote tail onto committed mirror using a disposable probe so
        //    failed OR pending CRDT imports never advance `committed_lsn` or mutate state.
        let mut seen_committed_ops: BTreeMap<OperationId, Digest> = BTreeMap::new();
        // Neither the metadata cursor nor the first surviving row proves that
        // earlier rows were applied. HELLO may advertise only a verified prefix.
        let mut applied_lsn = checkpoint_lsn;
        for row in &remote_tail {
            if row.epoch != epoch {
                continue;
            }
            if row.lsn != applied_lsn + 1 {
                dropped_remote_changes = dropped_remote_changes.saturating_add(1);
                break;
            }
            let mut probe = clone_engine(cfg, caps, committed_engine.as_mut())
                .map_err(|_| JournalError::CorruptStorage)?;
            match probe.import(&row.raw) {
                Ok(applied) if !applied.pending => {
                    committed_engine = probe;
                    applied_lsn = row.lsn;
                    seen_committed_ops.insert(row.op_id, sha256_digest(&row.raw));
                }
                _ => {
                    dropped_remote_changes = dropped_remote_changes.saturating_add(1);
                    break;
                }
            }
        }
        if stored_lsn > applied_lsn && dropped_remote_changes == 0 {
            dropped_remote_changes = 1;
        }
        let committed_lsn = applied_lsn;
        let has_installed_snapshot = committed_cp.is_some() || committed_lsn > 0;

        // 2b. Reconcile local outbox against durable committed state on startup (covers a crash
        //     between committing a remote echo/checkpoint and pruning the matching outbox row).
        // B1: Require POSITIVE coverage proof — matching committed op_id + digest, an ack at or
        //     below committed_lsn, or codec-level proof that every inserted block AND every
        //     delete range (Yrs) / peer clock span (Loro) is already present in committed state.
        //     Never prune on bare `probe.stamp() == committed_stamp`.
        let committed_stamp = committed_engine.stamp();
        let committed_cp_now = committed_engine
            .checkpoint(Cut::Full)
            .map_err(|_| JournalError::CorruptStorage)?;
        let mut startup_prune_ops = Vec::new();
        for entry in &outbox {
            if entry.epoch != epoch
                || !matches!(
                    entry.state,
                    OutboxState::Pending
                        | OutboxState::Acked { .. }
                        | OutboxState::Confirmed { .. }
                )
            {
                continue;
            }
            let covered_by_tail = seen_committed_ops
                .get(&entry.op_id)
                .is_some_and(|d| *d == entry.digest);
            let covered_by_ack = matches!(
                entry.state,
                OutboxState::Acked { lsn } | OutboxState::Confirmed { lsn }
                    if lsn <= committed_lsn
            );
            let covered_by_engine = if !covered_by_tail && !covered_by_ack && !entry.raw.is_empty()
            {
                match codec {
                    Codec::YrsV1 => yrs_update_covered_by_checkpoint(&committed_cp_now, &entry.raw)
                        .unwrap_or(false),
                    Codec::LoroV1 => {
                        loro_update_covered_by_stamp(&committed_stamp, &entry.raw).unwrap_or(false)
                    }
                }
            } else {
                false
            };
            if covered_by_tail || covered_by_ack || covered_by_engine {
                startup_prune_ops.push(entry.op_id);
            }
        }
        let mut existing_branches = journal.load_recovery_branches(scope)?;
        let mut used_recovery_branch_ids: BTreeSet<Uuid> =
            existing_branches.iter().map(|b| b.branch_id).collect();
        let mut next_recovery_seq = (used_recovery_branch_ids.len() as u64).saturating_add(1);

        let mut last_recovery_branch: Option<RecoveryBranchRecord> = None;
        let mut has_unreviewed_recovery = false;

        if !revoked && !startup_prune_ops.is_empty() {
            let committed_doc_now = committed_engine
                .project()
                .map_err(|_| JournalError::CorruptStorage)?;
            let mut shadowed_startup: Vec<OutboxEntry> = Vec::new();
            for op_id in &startup_prune_ops {
                if let Some(entry) = outbox.iter().find(|e| e.op_id == *op_id) {
                    let targets = intent_content_targets(&entry.intent);
                    if targets
                        .iter()
                        .any(|t| !committed_doc_now.nodes.contains_key(t))
                    {
                        shadowed_startup.push(entry.clone());
                    }
                }
            }
            if !shadowed_startup.is_empty() {
                let branch_id = next_unique_recovery_branch_id(
                    scope.doc_id,
                    &mut next_recovery_seq,
                    &used_recovery_branch_ids,
                );
                let branch = RecoveryBranchRecord {
                    branch_id,
                    doc_id: scope.doc_id,
                    old_epoch: epoch,
                    new_epoch: epoch,
                    created_at_ms: 0,
                    old_base_checkpoint: committed_cp_now.clone(),
                    unsent_outbox: shadowed_startup,
                    reconciled_op_ids: BTreeMap::new(),
                    unreconciled_op_ids: BTreeSet::new(),
                };
                journal.save_recovery_branch(scope, &branch)?;
                used_recovery_branch_ids.insert(branch_id);
                existing_branches.push(branch.clone());
                last_recovery_branch = Some(branch);
                has_unreviewed_recovery = true;
            }
            for op_id in &startup_prune_ops {
                journal.prune_outbox_entry(scope, *op_id)?;
            }
            outbox.retain(|e| !startup_prune_ops.contains(&e.op_id));
        }

        // Preserve unreviewed recovery branches (E3 / NeedBase / epoch-reset with unreconciled
        // or delete-shadowed reconciled edits) across restart until reviewed or dismissed.
        if !revoked && !has_unreviewed_recovery {
            if let Ok(committed_doc_now) = committed_engine.project() {
                for branch in existing_branches.iter().rev() {
                    let unreconciled_count = branch
                        .unsent_outbox
                        .iter()
                        .filter(|e| !branch.reconciled_op_ids.contains_key(&e.op_id))
                        .count();
                    let applied = journal.load_recovery_reapply_map(scope, branch.branch_id)?;
                    let has_unapplied =
                        unreconciled_count > 0 && applied.len() < unreconciled_count;
                    let has_shadowed = branch_has_shadowed_reconciled(branch, &committed_doc_now);
                    if has_unapplied || has_shadowed {
                        last_recovery_branch = Some(branch.clone());
                        has_unreviewed_recovery = true;
                        break;
                    }
                }
            }
        }

        // 3. Build speculative live engine + undo oracle over committed mirror + active outbox.
        let live_engine = rebuild_live_engine(cfg, caps, committed_engine.as_mut(), &outbox)
            .map_err(|_| JournalError::CorruptStorage)?;
        let undo_oracle = rebuild_live_engine(cfg, caps, committed_engine.as_mut(), &outbox)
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

        let committed_local_delete_digests: BTreeSet<Digest> = if codec == Codec::YrsV1 {
            seen_committed_ops.values().copied().collect()
        } else {
            BTreeSet::new()
        };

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
            undo_oracle,
            undo_oracle_synced: true,
            undo_oracle_clock_diverged: false,
            undo_applied_local_op_ids: BTreeSet::new(),
            undo_oracle_has_history: false,
            undo_history_cleared: false,
            post_diverge_replay: None,
            committed_lsn,
            server_head_lsn: committed_lsn,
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
            session_expired: false,
            recovery_saved: has_unreviewed_recovery,
            has_unreviewed_recovery,
            shadowed_base_checkpoints: BTreeMap::new(),
            recent_local_edits: VecDeque::new(),
            committed_local_delete_digests,
            pending_snapshot: None,
            buffered_during_snapshot: BTreeMap::new(),
            buffered_snapshot_bytes: 0,
            inbound: InboundSequencer::new(StreamDirection::ServerToClient),
            outbound: OutboundSequencer::new(),
            heartbeat_ms: u64::from(HEARTBEAT_INTERVAL_MS),
            last_activity_ms: 0,
            pending_ping_nonce: None,
            latest_presence: None,
            missed_heartbeats: 0,
            next_ping_nonce: 1,
            dropped_remote_changes,
            last_recovery_branch,
            next_recovery_seq,
            used_recovery_branch_ids,
            has_installed_snapshot,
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

    pub fn peer_counter(&self) -> u64 {
        self.lease.counter()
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

    /// Stable visible character identities for anchoring editor selections.
    pub fn live_text_identities(
        &self,
        target: EntityId,
    ) -> Result<Vec<maktab_collab::engine::TextCharIdentity>, CollabError> {
        self.live_engine.inspect_text_identities(target)
    }

    pub fn project_committed(&self) -> Result<SemanticDoc, CollabError> {
        self.committed_engine.project()
    }

    /// Truthful bilingual durability & sync indicator derived strictly from durable state:
    /// - Never reports `Synced` while offline, negotiating, catching up, installing a snapshot,
    ///   behind `server_head_lsn`, holding any pending/acked outbox entry, or holding any
    ///   rejected/isolated edit.
    /// - Never reports `RecoveryRequired` (`RecoveryBranchReady`) before the recovery branch
    ///   has been durably saved.
    pub fn save_status(&self) -> SaveStatus {
        if self.revoked || self.state == SyncState::Revoked {
            return SaveStatus::Revoked;
        }
        if self.session_expired {
            return SaveStatus::SessionExpired;
        }
        if self.quota_exhausted {
            return SaveStatus::UnsavedQuotaFull;
        }
        if self.state == SyncState::Recovering {
            return if self.recovery_saved {
                SaveStatus::RecoveryRequired
            } else {
                SaveStatus::RecoveryPending
            };
        }
        if self.has_unreviewed_recovery {
            return SaveStatus::RecoveryRequired;
        }
        if self
            .outbox
            .iter()
            .any(|e| matches!(e.state, OutboxState::Isolated { .. }))
        {
            return SaveStatus::EditRejected;
        }
        if self
            .outbox
            .iter()
            .any(|e| matches!(e.state, OutboxState::Pending | OutboxState::Acked { .. }))
        {
            return SaveStatus::SavedOnDevice;
        }
        if self.state != SyncState::Live
            || self.pending_snapshot.is_some()
            || self.committed_lsn < self.server_head_lsn
        {
            return SaveStatus::SavedOnDevice;
        }
        SaveStatus::Synced
    }

    /// Clear quota exhaustion flag after the user freed storage or saved an authorized copy.
    pub fn clear_quota_exhaustion(&mut self) {
        self.quota_exhausted = false;
    }

    /// Acknowledge and dismiss isolated (rejected) outbox entries after user review.
    pub fn dismiss_isolated_outbox(&mut self) -> Result<(), JournalError> {
        let isolated: Vec<OperationId> = self
            .outbox
            .iter()
            .filter(|e| matches!(e.state, OutboxState::Isolated { .. }))
            .map(|e| e.op_id)
            .collect();
        for op_id in isolated {
            self.journal.prune_outbox_entry(self.scope, op_id)?;
            self.outbox.retain(|e| e.op_id != op_id);
        }
        Ok(())
    }

    /// Acknowledge and dismiss an unreviewed recovery branch notification (e.g. after the user
    /// saved a separate copy or chose to discard the hidden edit).
    pub fn dismiss_recovery_branch(&mut self) {
        self.has_unreviewed_recovery = false;
        self.recovery_saved = false;
        if self.state == SyncState::Recovering {
            self.refresh_connection_state();
        }
    }

    /// Returns `true` if a prior clock-divergence resync had to discard local undo history.
    pub fn undo_history_cleared(&self) -> bool {
        self.undo_history_cleared
    }

    /// Returns and clears the `undo_history_cleared` flag so the UI can surface a one-time notice.
    pub fn take_undo_history_cleared(&mut self) -> bool {
        core::mem::take(&mut self.undo_history_cleared)
    }

    /// Apply a local edit offline or online:
    /// 1. Refuses if revoked or quota exhausted (prevents unsaved edits from piling up).
    /// 2. D5: Checks full server-broadcast OFFER CBOR budget before journaling, automatically
    ///    splitting large pastes / compounds into valid chunks that share `origin.action_group`
    ///    so they undo as one step; rejects non-splittable oversized intents before journaling.
    /// 3. Commits encrypted entries atomically to [`OfflineJournal`] BEFORE promoting `live_engine`.
    /// 4. Returns the final `Batch` only after durable local save completes ("Saved on device").
    pub fn apply_local_edit(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<Batch, JournalError> {
        let (chunks, batches) = self.apply_local_edit_batches(origin, intent)?;
        if chunks.is_empty() {
            // Pure CRDT no-op: nothing was journaled or mutated on `live_engine`.
            return batches.into_iter().last().ok_or(JournalError::IoFailed);
        }
        if let Some((_, ref mut log)) = self.post_diverge_replay {
            if log.len().saturating_add(chunks.len()) <= MAX_POST_DIVERGE_REPLAY_EVENTS {
                for chunk_intent in &chunks {
                    log.push(PostDivergeEvent::Local {
                        origin,
                        intent: chunk_intent.clone(),
                    });
                }
            } else {
                self.post_diverge_replay = None;
            }
        }
        if self.undo_oracle_synced {
            if origin.source.is_undoable() {
                let mut ok = true;
                for chunk_intent in &chunks {
                    if self
                        .undo_oracle
                        .transact(origin, chunk_intent.clone())
                        .is_err()
                    {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    self.undo_oracle_has_history = true;
                } else if self.undo_oracle_clock_diverged {
                    self.resync_undo_oracle_from_live()?;
                } else {
                    self.undo_oracle_synced = false;
                }
            } else {
                for batch in &batches {
                    match self.undo_oracle.import(&batch.raw) {
                        Ok(a) if !a.pending => {}
                        _ if self.undo_oracle_clock_diverged => {
                            self.resync_undo_oracle_from_live()?;
                            break;
                        }
                        _ => {
                            self.undo_oracle_synced = false;
                            break;
                        }
                    }
                }
            }
            if self.undo_oracle_synced {
                for batch in &batches {
                    self.undo_applied_local_op_ids.insert(batch.op_id);
                }
            }
        }
        batches.into_iter().last().ok_or(JournalError::IoFailed)
    }

    fn apply_local_edit_batches(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<(Vec<Intent>, Vec<Batch>), JournalError> {
        if self.revoked || self.state == SyncState::Revoked {
            return Err(JournalError::Revoked);
        }
        if self.quota_exhausted {
            return Err(JournalError::QuotaExhausted);
        }

        // Fast path: try the single unsplit intent first when its JSON is reasonably small
        // and its counter span fits inside `MAX_UPDATE_FRAME_BYTES`.
        let single_json_len = serde_json::to_vec(&intent)
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if single_json_len <= 32 * 1024 && !intent_exceeds_single_op_budget(&intent) {
            let pre_clock = self
                .live_engine
                .peer_clock_in_stamp(&self.live_engine.stamp(), self.lease.peer())
                .unwrap_or(0);
            let mut prepared = self
                .live_engine
                .prepare_transact(origin, intent.clone())
                .map_err(|_| JournalError::IoFailed)?;
            // If the intent was a true CRDT no-op (e.g. `TextUnmark` on unmarked text in Loro
            // or deleting an absent metadata/attr key in Yrs), do NOT journal an unsendable
            // zero-advancement batch into the outbox (server admission rejects non-advancing
            // updates as `OverlappingClock`/`Corrupt`).
            let is_crdt_noop = match self.codec {
                Codec::LoroV1 => prepared.post_engine_clock == pre_clock,
                Codec::YrsV1 => {
                    prepared.post_engine_clock == pre_clock
                        && !self
                            .live_engine
                            .checkpoint(Cut::Full)
                            .ok()
                            .and_then(|cp| {
                                yrs_update_adds_delete_ranges(&cp, &prepared.batch.raw).ok()
                            })
                            .unwrap_or(false)
                }
            };
            if is_crdt_noop {
                let noop_batch = prepared.batch.clone();
                self.live_engine.abort_prepared();
                return Ok((Vec::new(), vec![noop_batch]));
            }
            let prev_counter = self.lease.counter();
            let new_counter = self.lease.next_counter();
            let op_id = mint_op_id(self.scope.doc_id, self.lease.peer(), new_counter);
            prepared.batch.op_id = op_id;
            let digest = sha256_digest(&prepared.batch.raw);
            let intent_json =
                serde_json::to_vec(&prepared.batch.intent).map_err(|_| JournalError::IoFailed)?;
            let loro_ops_ok = self.codec != Codec::LoroV1
                || prepared.post_engine_clock.saturating_sub(pre_clock)
                    <= MAX_UPDATE_FRAME_BYTES as u64;
            let budget_ok = loro_ops_ok
                && OfferMetadata::from_parts(
                    op_id,
                    self.lease.peer(),
                    prepared.batch.base.clone(),
                    intent_json,
                    prepared.batch.raw.len(),
                    digest,
                    self.policy_rev,
                )
                .and_then(|offer| validate_offer_server_broadcast_budget(&offer))
                .is_ok();

            if budget_ok {
                let local_seq = self.next_local_seq;
                let entry = OutboxEntry {
                    epoch: self.epoch,
                    local_seq,
                    peer_counter: new_counter,
                    op_id,
                    peer: self.lease.peer(),
                    base: prepared.batch.base.clone(),
                    intent: prepared.batch.intent.clone(),
                    raw: prepared.batch.raw.clone(),
                    digest,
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
                return Ok((vec![intent], vec![batch]));
            }

            self.lease.rollback_counter(prev_counter);
            self.live_engine.abort_prepared();
        }

        // D5: Split large pastes / compounds into server-broadcast-valid batches that share
        // `origin.action_group` and commit atomically in ONE journal transaction.
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        const CHUNK_BUDGETS: [(usize, usize); 6] = [
            (24 * 1024, 24 * 1024),
            (12 * 1024, 12 * 1024),
            (6 * 1024, 6 * 1024),
            (3 * 1024, 3 * 1024),
            (1024, 1024),
            (256, 256),
        ];
        let mut last_err = JournalError::BudgetExceeded;

        for (max_chunk_bytes, max_chunk_chars) in CHUNK_BUDGETS {
            let chunks = split_intent_for_offer_budget(&intent, max_chunk_bytes, max_chunk_chars);
            let mut probe_live = clone_engine(cfg, self.caps, self.live_engine.as_mut())
                .map_err(|_| JournalError::CorruptStorage)?;
            let prev_counter = self.lease.counter();
            let mut next_seq = self.next_local_seq;
            let mut max_engine_clock = 0u64;
            let mut entries = Vec::with_capacity(chunks.len());
            let mut all_fit = true;

            for chunk in &chunks {
                let pre_clock = probe_live
                    .peer_clock_in_stamp(&probe_live.stamp(), self.lease.peer())
                    .unwrap_or(0);
                let mut prepared = match probe_live.prepare_transact(origin, chunk.clone()) {
                    Ok(p) => p,
                    Err(_) => {
                        self.lease.rollback_counter(prev_counter);
                        return Err(JournalError::IoFailed);
                    }
                };
                let new_counter = self.lease.next_counter();
                let op_id = mint_op_id(self.scope.doc_id, self.lease.peer(), new_counter);
                prepared.batch.op_id = op_id;
                let digest = sha256_digest(&prepared.batch.raw);
                let intent_json = match serde_json::to_vec(&prepared.batch.intent) {
                    Ok(v) => v,
                    Err(_) => {
                        self.lease.rollback_counter(prev_counter);
                        return Err(JournalError::IoFailed);
                    }
                };
                let loro_ops_ok = self.codec != Codec::LoroV1
                    || prepared.post_engine_clock.saturating_sub(pre_clock)
                        <= MAX_UPDATE_FRAME_BYTES as u64;
                let fit = loro_ops_ok
                    && OfferMetadata::from_parts(
                        op_id,
                        self.lease.peer(),
                        prepared.batch.base.clone(),
                        intent_json,
                        prepared.batch.raw.len(),
                        digest,
                        self.policy_rev,
                    )
                    .and_then(|offer| validate_offer_server_broadcast_budget(&offer))
                    .is_ok();
                if !fit {
                    all_fit = false;
                    last_err = JournalError::BudgetExceeded;
                    break;
                }
                max_engine_clock = max_engine_clock.max(prepared.post_engine_clock);
                let entry = OutboxEntry {
                    epoch: self.epoch,
                    local_seq: next_seq,
                    peer_counter: new_counter,
                    op_id,
                    peer: self.lease.peer(),
                    base: prepared.batch.base.clone(),
                    intent: prepared.batch.intent.clone(),
                    raw: prepared.batch.raw.clone(),
                    digest,
                    state: OutboxState::Pending,
                };
                if probe_live.commit_prepared(prepared).is_err() {
                    self.lease.rollback_counter(prev_counter);
                    return Err(JournalError::CorruptStorage);
                }
                next_seq = next_seq.saturating_add(1);
                entries.push(entry);
            }

            if !all_fit {
                self.lease.rollback_counter(prev_counter);
                continue;
            }

            let final_counter = self.lease.counter();
            if let Err(err) = self.journal.append_outbox_batch_atomic(
                self.scope,
                &entries,
                final_counter,
                max_engine_clock,
            ) {
                self.lease.rollback_counter(prev_counter);
                if err == JournalError::QuotaExhausted {
                    self.quota_exhausted = true;
                }
                return Err(err);
            }

            let batches: Vec<Batch> = entries
                .iter()
                .map(|entry| Batch {
                    op_id: entry.op_id,
                    peer: entry.peer,
                    base: entry.base.clone(),
                    intent: entry.intent.clone(),
                    raw: entry.raw.clone(),
                })
                .collect();
            self.live_engine = probe_live;
            self.next_local_seq = next_seq;
            self.outbox.extend(entries);
            tracing::info!(
                name: "journal.flush",
                codec = self.codec.as_str(),
                epoch = u64::from(self.epoch),
                lsn = self.committed_lsn,
                byte_count = batches.iter().map(|b| b.raw.len() as u64).sum::<u64>(),
                queue_depth = self.outbox.len() as u64,
                outcome = "committed",
                reason = "split_batches",
            );
            return Ok((chunks, batches));
        }

        Err(last_err)
    }

    /// A2 / B8 / B9: Execute an actor-scoped local undo and emit it as verified ordinary typed
    /// [`Intent`]s (never raw `Intent::UndoStep`), preserving per-actor undo/redo history across
    /// interleaved remote edits (including split ranges), reconnects, and full compaction.
    pub fn undo_local_edit(&mut self, origin: LocalOrigin) -> Result<Batch, JournalError> {
        self.apply_typed_undo_or_redo(origin, true)
    }

    /// A2 / B8 / B9: Execute an actor-scoped local redo and emit it as verified ordinary typed
    /// [`Intent`]s (never raw `Intent::RedoStep`).
    pub fn redo_local_edit(&mut self, origin: LocalOrigin) -> Result<Batch, JournalError> {
        self.apply_typed_undo_or_redo(origin, false)
    }

    /// Returns `true` when the local undo oracle is in sync with the live document.
    pub fn undo_oracle_synced(&self) -> bool {
        self.undo_oracle_synced
    }

    fn apply_typed_undo_or_redo(
        &mut self,
        origin: LocalOrigin,
        is_undo: bool,
    ) -> Result<Batch, JournalError> {
        if self.revoked || self.state == SyncState::Revoked {
            return Err(JournalError::Revoked);
        }
        if self.quota_exhausted {
            return Err(JournalError::QuotaExhausted);
        }
        // D4: Never run undo/redo if the undo oracle failed any import/snapshot merge or is
        // behind the live document — doing so could delete remote edits!
        if !self.undo_oracle_synced {
            return Err(JournalError::CorruptStorage);
        }
        let before_doc = self
            .live_engine
            .project()
            .map_err(|_| JournalError::CorruptStorage)?;
        let oracle_doc = self
            .undo_oracle
            .project()
            .map_err(|_| JournalError::CorruptStorage)?;
        if !semantic_docs_equivalent(&oracle_doc, &before_doc) {
            self.undo_oracle_synced = false;
            return Err(JournalError::CorruptStorage);
        }
        let prepared_oracle = if is_undo {
            self.undo_oracle.prepare_undo(origin)
        } else {
            self.undo_oracle.prepare_redo(origin)
        }
        .map_err(|err| {
            let cleared = self.undo_history_cleared;
            let mapped = map_undo_err(err, cleared);
            if mapped == JournalError::UndoHistoryCleared {
                self.undo_history_cleared = false;
            }
            mapped
        })?;

        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        let mut probe = match clone_engine(cfg, self.caps, self.undo_oracle.as_mut()) {
            Ok(p) => p,
            Err(_) => {
                self.undo_oracle.abort_prepared();
                return Err(JournalError::CorruptStorage);
            }
        };
        if probe.import(&prepared_oracle.batch.raw).is_err() {
            self.undo_oracle.abort_prepared();
            return Err(JournalError::CorruptStorage);
        }
        // D1 & D2: Derive typed intents directly from CRDT character identities and actual
        // retained text containers (never assuming deleted nodes have empty text, and never
        // matching identical characters from different actors by character equality!).
        let typed_intent = match derive_typed_intent_from_engines(
            self.live_engine.as_ref(),
            self.undo_oracle.as_ref(),
            probe.as_ref(),
        ) {
            Ok(Some(intent)) => intent,
            Ok(None) => {
                self.undo_oracle.abort_prepared();
                return Err(JournalError::UndoStackEmpty);
            }
            Err(_) => {
                self.undo_oracle.abort_prepared();
                return Err(JournalError::CorruptStorage);
            }
        };

        // E2 defense-in-depth: Refuse any structural undo that would delete a node holding
        // another actor's live text, marks, attributes, or list items.
        if is_undo {
            for deleted_id in intent_deleted_nodes(&typed_intent) {
                match self
                    .live_engine
                    .node_has_foreign_live_content(deleted_id, self.lease.peer())
                {
                    Ok(true) => {
                        self.undo_oracle.abort_prepared();
                        return Err(JournalError::UndoBlocked(
                            UndoBlockReason::ConcurrentDescendant,
                        ));
                    }
                    Ok(false) => {}
                    Err(_) => {
                        self.undo_oracle.abort_prepared();
                        return Err(JournalError::CorruptStorage);
                    }
                }
            }
        }

        let wire_origin = LocalOrigin {
            source: ActionSource::Bot,
            ..origin
        };
        let (_, batches) = match self.apply_local_edit_batches(wire_origin, typed_intent) {
            Ok(res) => res,
            Err(err) => {
                self.undo_oracle.abort_prepared();
                return Err(err);
            }
        };
        if self.undo_oracle.commit_prepared(prepared_oracle).is_err() {
            self.undo_oracle_synced = false;
            return Err(JournalError::CorruptStorage);
        }
        self.undo_oracle_clock_diverged = true;
        if let Ok(cp) = self.live_engine.checkpoint(Cut::Full) {
            self.post_diverge_replay = Some((cp, Vec::new()));
        } else {
            self.post_diverge_replay = None;
        }
        for b in &batches {
            self.undo_applied_local_op_ids.insert(b.op_id);
        }
        batches.into_iter().last().ok_or(JournalError::IoFailed)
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
        self.session_expired = false;
        self.pending_snapshot = None;
        self.buffered_during_snapshot.clear();
        self.buffered_snapshot_bytes = 0;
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
        // Reserve zero-epoch discovery strictly for genuinely empty, brand-new journals so
        // discovery can NEVER silently bypass epoch recovery over unsent/local edits.
        let is_genuinely_new =
            self.committed_lsn == 0 && !self.has_installed_snapshot && self.outbox.is_empty();
        let wire_epoch = if discovery_zero_epoch && is_genuinely_new {
            0
        } else {
            self.epoch
        };
        encode_frame(self.scope.doc_id, wire_epoch, seq, &FrameBody::Hello(hello))
    }

    /// Emit `NEED(MissingTail)` if the client is still behind `server_head_lsn` after a
    /// paged replay or snapshot install without an in-flight snapshot fetch.
    pub fn poll_catchup_need(&mut self) -> Result<Option<Vec<u8>>, CollabError> {
        if matches!(
            self.state,
            SyncState::Offline | SyncState::Revoked | SyncState::Recovering
        ) {
            return Ok(None);
        }
        if self.pending_snapshot.is_none() && self.committed_lsn < self.server_head_lsn {
            return self.encode_need_frame(NeedReason::MissingTail).map(Some);
        }
        Ok(None)
    }

    /// Emit `NEED` from the current committed vector whenever `take_resync_request()` fires
    /// (e.g., after a bad waiting or stored remote change was dropped).
    pub fn poll_resync_need(&mut self) -> Result<Option<Vec<u8>>, CollabError> {
        if !self.committed_engine.take_resync_request() {
            return Ok(None);
        }
        self.encode_need_frame(NeedReason::ResyncRequested)
            .map(Some)
    }

    fn encode_need_frame(&mut self, reason: NeedReason) -> Result<Vec<u8>, CollabError> {
        let seq = self.outbound.next_single()?;
        let need = NeedPayload {
            after_lsn: self.committed_lsn,
            vector: self.committed_engine.stamp().vector,
            reason,
        };
        encode_frame(self.scope.doc_id, self.epoch, seq, &FrameBody::Need(need))
    }

    /// Share an ephemeral selection on the same ordered stream as edits.
    pub fn encode_presence(
        &mut self,
        payload: PresencePayload,
    ) -> Result<Option<Vec<u8>>, CollabError> {
        if self.state != SyncState::Live {
            return Ok(None);
        }
        let mut outbound = self.outbound;
        let frame = encode_frame(
            self.scope.doc_id,
            self.epoch,
            outbound.next_single()?,
            &FrameBody::Presence(payload),
        )?;
        self.outbound = outbound;
        Ok(Some(frame))
    }

    /// Consume the latest remote selection without persisting it in the journal.
    pub fn take_presence(&mut self) -> Option<PresencePayload> {
        self.latest_presence.take()
    }

    /// Encode all pending local outbox entries in dependency order as `(OFFER, UPDATE)` pairs,
    /// carrying each entry's durable journaled `peer_counter` so counters stay continuous
    /// across disconnects and reconnects.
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
            )?
            .with_peer_counter(entry.peer_counter);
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
        let mut actions = Vec::new();
        if self.state == SyncState::CatchingUp
            && self.pending_snapshot.is_none()
            && self.committed_lsn < self.server_head_lsn
        {
            if let Ok(need) = self.encode_need_frame(NeedReason::MissingTail) {
                actions.push(ClientAction::SendBinary(need));
            }
        }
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
            Ok(bytes) => {
                actions.push(ClientAction::SendBinary(bytes));
                actions
            }
            Err(_) => {
                self.on_disconnect();
                vec![ClientAction::CloseSocket { retryable: true }]
            }
        }
    }

    /// Handle socket disconnect cleanly: discards incomplete inbound pair and moves to `Offline`.
    pub fn on_disconnect(&mut self) {
        self.latest_presence = None;
        self.inbound.reset_on_disconnect();
        self.pending_snapshot = None;
        self.buffered_during_snapshot.clear();
        self.buffered_snapshot_bytes = 0;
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
                if sha256_digest(&pair.raw) != pair.offer.sha256 {
                    return Err(JournalError::CorruptStorage);
                }
                // Guard against pre-floor / old-epoch bytes ever entering a shallow document.
                if guard_no_prefloor_import(self.epoch, self.floor_lsn, pair.epoch, Some(lsn))
                    .is_err()
                {
                    return Ok(Vec::new());
                }
                self.server_head_lsn = self.server_head_lsn.max(lsn);

                // Snapshot install barrier: while a snapshot is in flight, buffer later pairs
                // instead of mutating `committed_lsn` prematurely or letting snapshot install
                // rewind newer state.
                if let Some(ref snap) = self.pending_snapshot {
                    if pair.epoch == snap.stamp.epoch && lsn > snap.at_lsn {
                        let add = pair.raw.len();
                        if !self.buffered_during_snapshot.contains_key(&lsn)
                            && self.buffered_during_snapshot.len() < MAX_BUFFERED_SNAPSHOT_PAIRS
                            && self.buffered_snapshot_bytes.saturating_add(add)
                                <= MAX_BUFFERED_SNAPSHOT_BYTES
                        {
                            self.buffered_snapshot_bytes =
                                self.buffered_snapshot_bytes.saturating_add(add);
                            self.buffered_during_snapshot.insert(
                                lsn,
                                BufferedSnapshotPair {
                                    epoch: pair.epoch,
                                    op_id: pair.offer.op_id,
                                    raw: pair.raw,
                                    sha256: pair.offer.sha256,
                                },
                            );
                        }
                    }
                    return Ok(Vec::new());
                }

                // Duplicate already-applied LSN is harmless.
                if lsn <= self.committed_lsn {
                    return Ok(Vec::new());
                }
                // Gap detected: request missing tail via NEED without skipping.
                if lsn != self.committed_lsn + 1 {
                    let need = self
                        .encode_need_frame(NeedReason::MissingTail)
                        .map_err(|_| JournalError::IoFailed)?;
                    return Ok(vec![ClientAction::SendBinary(need)]);
                }

                // Validate remote update in a disposable engine FIRST! If import fails OR leaves
                // pending causal dependencies, do NOT persist the row, do NOT advance
                // `committed_lsn`, and do NOT prune local outbox.
                let mut probe = self.clone_committed_engine()?;
                match probe.import(&pair.raw) {
                    Ok(applied) if !applied.pending => {}
                    _ => {
                        self.dropped_remote_changes = self.dropped_remote_changes.saturating_add(1);
                        let need = self
                            .encode_need_frame(NeedReason::ResyncRequested)
                            .map_err(|_| JournalError::IoFailed)?;
                        return Ok(vec![ClientAction::SendBinary(need)]);
                    }
                }

                // Prune matching local outbox batch ONLY when digest & payload coverage verify,
                // atomically in the SAME durable transaction as the remote echo commit.
                let matched_local = self
                    .outbox
                    .iter()
                    .find(|e| {
                        e.op_id == pair.offer.op_id
                            && e.digest == pair.offer.sha256
                            && e.digest == sha256_digest(&pair.raw)
                    })
                    .cloned();
                let prune_op = matched_local.as_ref().map(|e| e.op_id);

                // E3: Detect both concurrent-delete orders BEFORE pruning or replacing committed state!
                let need_e3_check = matched_local.is_some()
                    || !self.outbox.is_empty()
                    || !self.recent_local_edits.is_empty();
                let mut e3_order2_hidden: Vec<OutboxEntry> = Vec::new();
                let mut e3_pre_delete_cp: Option<Checkpoint> = None;
                let mut e3_order1_hidden: Option<(OutboxEntry, Checkpoint)> = None;
                let mut post_clock_for_local: u64 = 0;
                let mut retire_recent = BTreeSet::new();

                if need_e3_check {
                    let before_doc = self
                        .committed_engine
                        .project()
                        .map_err(|_| JournalError::CorruptStorage)?;
                    let after_doc = probe.project().map_err(|_| JournalError::CorruptStorage)?;

                    let removed_nodes: BTreeSet<EntityId> = before_doc
                        .nodes
                        .keys()
                        .filter(|id| !after_doc.nodes.contains_key(id))
                        .copied()
                        .collect();

                    if !removed_nodes.is_empty() {
                        // Snapshot pre-delete committed checkpoint once if any active outbox
                        // or concurrent recent local edit targets a removed node.
                        let any_outbox_hit = self.outbox.iter().any(|e| {
                            e.state.is_active_speculative()
                                && intent_content_targets(&e.intent)
                                    .iter()
                                    .any(|t| removed_nodes.contains(t))
                        });
                        if any_outbox_hit {
                            if let Ok(cp_before) = self.committed_engine.checkpoint(Cut::Full) {
                                for e in &self.outbox {
                                    if e.state.is_active_speculative()
                                        && intent_content_targets(&e.intent)
                                            .iter()
                                            .any(|t| removed_nodes.contains(t))
                                    {
                                        self.shadowed_base_checkpoints
                                            .entry(e.op_id)
                                            .or_insert_with(|| cp_before.clone());
                                    }
                                }
                                e3_pre_delete_cp = Some(cp_before);
                            }
                        }

                        // Order 2: Remote delete arrived AFTER our local edit settled, and the
                        // remote deleter's `offer.base` did NOT include our edit's clock!
                        if pair.offer.peer != self.lease.peer() {
                            for tracked in &self.recent_local_edits {
                                let hit = tracked.targets.iter().any(|t| removed_nodes.contains(t));
                                if hit {
                                    let base_clk = self
                                        .committed_engine
                                        .peer_clock_in_stamp(&pair.offer.base, tracked.entry.peer)
                                        .unwrap_or(0);
                                    if base_clk < tracked.post_clock {
                                        e3_order2_hidden.push(tracked.entry.clone());
                                    }
                                    retire_recent.insert(tracked.entry.op_id);
                                }
                            }
                            if !e3_order2_hidden.is_empty() && e3_pre_delete_cp.is_none() {
                                e3_pre_delete_cp = self.committed_engine.checkpoint(Cut::Full).ok();
                            }
                        }
                    }

                    // Order 1: Our own local edit settled, and its target node is ALREADY absent
                    // from the projected document!
                    if let Some(ref entry) = matched_local {
                        let targets = intent_content_targets(&entry.intent);
                        if !targets.is_empty() {
                            if targets.iter().any(|t| !after_doc.nodes.contains_key(t)) {
                                let base_cp = self
                                    .shadowed_base_checkpoints
                                    .get(&entry.op_id)
                                    .cloned()
                                    .or_else(|| self.committed_engine.checkpoint(Cut::Full).ok())
                                    .ok_or(JournalError::CorruptStorage)?;
                                e3_order1_hidden = Some((entry.clone(), base_cp));
                            } else {
                                post_clock_for_local = probe
                                    .peer_clock_in_stamp(&probe.stamp(), entry.peer)
                                    .unwrap_or(0);
                            }
                        }
                    }
                }

                // Persist any E3 recovery branch BEFORE pruning the outbox or advancing committed state.
                if let Some((entry, base_cp)) = e3_order1_hidden {
                    self.preserve_shadowed_edits_as_recovery_branch(vec![entry], base_cp, now_ms)?;
                }
                if !e3_order2_hidden.is_empty() {
                    let base_cp = e3_pre_delete_cp
                        .or_else(|| self.committed_engine.checkpoint(Cut::Full).ok())
                        .ok_or(JournalError::CorruptStorage)?;
                    self.preserve_shadowed_edits_as_recovery_branch(
                        e3_order2_hidden,
                        base_cp,
                        now_ms,
                    )?;
                }

                // A failed recovery write must leave all evidence for redelivery.
                // Once durable, avoid a second branch if the tail write fails.
                if !retire_recent.is_empty() {
                    self.recent_local_edits
                        .retain(|t| !retire_recent.contains(&t.entry.op_id));
                }
                let row = CommittedRemoteRow {
                    lsn,
                    epoch: pair.epoch,
                    op_id: pair.offer.op_id,
                    raw: pair.raw.clone(),
                };
                self.journal
                    .append_committed_remote_and_prune_outbox_atomic(self.scope, &row, prune_op)?;
                self.committed_engine = probe;
                self.committed_lsn = lsn;
                if let Some(op_id) = prune_op {
                    self.outbox.retain(|e| e.op_id != op_id);
                    self.shadowed_base_checkpoints.remove(&op_id);
                    if let Some(entry) = matched_local {
                        if self.codec == Codec::YrsV1 {
                            self.committed_local_delete_digests.insert(entry.digest);
                        }
                        let targets = intent_content_targets(&entry.intent);
                        if !targets.is_empty() && post_clock_for_local > 0 {
                            self.recent_local_edits.push_back(TrackedLocalEdit {
                                entry,
                                post_clock: post_clock_for_local,
                                targets,
                            });
                            while self.recent_local_edits.len() > MAX_TRACKED_RECENT_LOCAL_EDITS {
                                self.recent_local_edits.pop_front();
                            }
                        }
                    }
                }
                self.prune_superseded_yrs_pure_deletes()?;

                // B9 & D4: Merge remote pair directly into `live_engine` and `undo_oracle`
                // without `restore()` so per-actor undo/redo history survives remote edits,
                // NEVER ignoring an `undo_oracle` import error!
                if !self.undo_applied_local_op_ids.contains(&pair.offer.op_id) {
                    if let Some((_, ref mut log)) = self.post_diverge_replay {
                        if log.len() < MAX_POST_DIVERGE_REPLAY_EVENTS {
                            log.push(PostDivergeEvent::Remote {
                                raw: pair.raw.clone(),
                            });
                        } else {
                            self.post_diverge_replay = None;
                        }
                    }
                }
                match self.live_engine.import(&pair.raw) {
                    Ok(a) if !a.pending => {}
                    _ => self.rebuild_speculative_live()?,
                }
                if !self.undo_applied_local_op_ids.contains(&pair.offer.op_id)
                    && self.undo_oracle_synced
                {
                    match self.undo_oracle.import(&pair.raw) {
                        Ok(a) if !a.pending => {
                            if self.undo_oracle_clock_diverged {
                                let same = match (
                                    self.undo_oracle.project(),
                                    self.live_engine.project(),
                                ) {
                                    (Ok(o), Ok(l)) => semantic_docs_equivalent(&o, &l),
                                    _ => false,
                                };
                                if !same {
                                    // A remote edit targeted a CRDT item ID minted by
                                    // `live_engine`'s typed undo/redo that differed from
                                    // `undo_oracle`'s native undo ID. Resync `undo_oracle`
                                    // cleanly to exact `live_engine` clock/ID lockstep!
                                    self.resync_undo_oracle_from_live()?;
                                }
                            }
                        }
                        _ if self.undo_oracle_clock_diverged => {
                            // A remote edit causally depended on `live_engine`'s local-peer
                            // clock from an earlier typed undo/redo whose clock span differed
                            // from `undo_oracle`'s native undo. Resync `undo_oracle` cleanly
                            // from durable state + outbox so it never stays permanently stuck
                            // behind `live_engine`.
                            self.resync_undo_oracle_from_live()?;
                        }
                        _ => {
                            self.undo_oracle_synced = false;
                        }
                    }
                }
                self.refresh_connection_state();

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
                    let has_local_state = !self.outbox.is_empty()
                        || self.committed_lsn > 0
                        || self.has_installed_snapshot;
                    if ctrl.header.epoch > self.epoch && has_local_state {
                        self.pending_snapshot = None;
                        self.buffered_during_snapshot.clear();
                        self.buffered_snapshot_bytes = 0;
                        self.recovery_saved = false;
                        self.state = SyncState::Recovering;
                        return Ok(vec![ClientAction::EpochResetRequired(ResetPayload {
                            reason: ResetReason::StaleEpoch,
                            current_epoch: ctrl.header.epoch,
                            checkpoint_id: Uuid::nil(),
                            floor_lsn: w.floor_lsn,
                        })]);
                    }
                    self.epoch = ctrl.header.epoch.max(self.epoch);
                    self.floor_lsn = w.floor_lsn;
                    self.server_head_lsn = w.head_lsn;
                    self.acl_generation = w.generation;
                    self.heartbeat_ms = u64::from(w.heartbeat_ms);
                    self.refresh_connection_state();
                    Ok(Vec::new())
                }
                FrameBody::Ack(ack) => {
                    self.handle_ack(ack)?;
                    Ok(Vec::new())
                }
                FrameBody::Snapshot(snap) => {
                    // Reject/ignore stale snapshot behind our already-applied cursor in same epoch,
                    // while allowing an initial genesis snapshot at LSN 0 before any snapshot is
                    // installed.
                    let is_stale_same_epoch = snap.stamp.epoch == self.epoch
                        && (snap.at_lsn < self.committed_lsn
                            || (snap.at_lsn == self.committed_lsn && self.has_installed_snapshot));
                    if is_stale_same_epoch {
                        return Ok(Vec::new());
                    }
                    self.server_head_lsn = self.server_head_lsn.max(snap.at_lsn);
                    self.pending_snapshot = Some(snap.clone());
                    self.buffered_during_snapshot
                        .retain(|&lsn, _| lsn > snap.at_lsn);
                    self.buffered_snapshot_bytes = self
                        .buffered_during_snapshot
                        .values()
                        .map(|p| p.raw.len())
                        .sum();
                    self.state = SyncState::CatchingUp;
                    Ok(vec![ClientAction::FetchSnapshot(snap)])
                }
                FrameBody::Reset(reset) => {
                    self.pending_snapshot = None;
                    self.buffered_during_snapshot.clear();
                    self.buffered_snapshot_bytes = 0;
                    self.recovery_saved = false;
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
                FrameBody::Need(need) => self.handle_server_need(need, now_ms),
                FrameBody::Presence(presence) => {
                    self.latest_presence = Some(presence);
                    Ok(Vec::new())
                }
                _ => Err(JournalError::CorruptStorage),
            },
        }
    }

    fn handle_server_need(
        &mut self,
        need: NeedPayload,
        now_ms: u64,
    ) -> Result<Vec<ClientAction>, JournalError> {
        self.server_head_lsn = self.server_head_lsn.max(need.after_lsn);
        if need.after_lsn > self.committed_lsn {
            // We are behind the server floor/head: ask for missing tail (or snapshot) first,
            // unless a snapshot fetch is already in flight.
            self.state = SyncState::CatchingUp;
            if self.pending_snapshot.is_some() {
                return Ok(Vec::new());
            }
            let frame = self
                .encode_need_frame(NeedReason::MissingTail)
                .map_err(|_| JournalError::IoFailed)?;
            return Ok(vec![ClientAction::SendBinary(frame)]);
        }
        if need.reason == NeedReason::MissingBase {
            let stuck: Vec<OutboxEntry> = self
                .outbox
                .iter()
                .filter(|e| e.epoch == self.epoch && e.state.is_active_speculative())
                .cloned()
                .collect();
            if !stuck.is_empty() {
                let old_base = self
                    .committed_engine
                    .checkpoint(Cut::Full)
                    .map_err(|_| JournalError::CorruptStorage)?;
                let branch_id = self.allocate_unique_recovery_branch_id();
                let branch = build_recovery_branch_record(
                    self.scope.doc_id,
                    branch_id,
                    self.epoch,
                    self.epoch,
                    now_ms,
                    old_base,
                    stuck,
                    &UnavailableReconciler,
                );
                // Save encrypted recovery branch FIRST before isolating stuck outbox entries.
                self.journal.save_recovery_branch(self.scope, &branch)?;
                self.used_recovery_branch_ids.insert(branch_id);
                for entry in &mut self.outbox {
                    if entry.epoch == self.epoch && entry.state.is_active_speculative() {
                        entry.state = OutboxState::isolated(WireErrorCode::NeedBase);
                        self.journal
                            .update_outbox_state(self.scope, entry.op_id, entry.state)?;
                    }
                }
                self.rebuild_speculative_live()?;
                self.last_recovery_branch = Some(branch);
                self.recovery_saved = true;
                self.has_unreviewed_recovery = true;
                self.state = SyncState::Recovering;
            }
        }
        Ok(Vec::new())
    }

    fn handle_ack(&mut self, ack: AckPayload) -> Result<(), JournalError> {
        // Verify BOTH operation id AND SHA-256 digest before trusting an ACK!
        let Some(entry) = self.outbox.iter_mut().find(|e| e.op_id == ack.op_id) else {
            return Err(JournalError::CorruptStorage);
        };
        if entry.digest != ack.sha256 {
            return Err(JournalError::CorruptStorage);
        }
        self.server_head_lsn = self.server_head_lsn.max(ack.lsn);
        if ack.lsn <= self.committed_lsn {
            // D9: Committed state (including a compacted snapshot) already covers `ack.lsn`,
            // so retire the matching outbox entry durably right away rather than leaving it
            // pending forever when compaction pruned its WAL echo!
            // E3: If the retired edit's target node is absent from the projected document,
            // preserve it in an encrypted recovery branch BEFORE pruning.
            let retired = entry.clone();
            let targets = intent_content_targets(&retired.intent);
            if !targets.is_empty() {
                let committed_doc = self
                    .committed_engine
                    .project()
                    .map_err(|_| JournalError::CorruptStorage)?;
                if targets.iter().any(|t| !committed_doc.nodes.contains_key(t)) {
                    let base_cp = self
                        .shadowed_base_checkpoints
                        .remove(&retired.op_id)
                        .or_else(|| self.committed_engine.checkpoint(Cut::Full).ok())
                        .ok_or(JournalError::CorruptStorage)?;
                    self.preserve_shadowed_edits_as_recovery_branch(
                        vec![retired],
                        base_cp,
                        self.last_activity_ms,
                    )?;
                }
            }
            self.journal.prune_outbox_entry(self.scope, ack.op_id)?;
            if self.codec == Codec::YrsV1 {
                self.committed_local_delete_digests.insert(ack.sha256);
            }
            self.outbox.retain(|e| e.op_id != ack.op_id);
            self.shadowed_base_checkpoints.remove(&ack.op_id);
            self.refresh_connection_state();
            return Ok(());
        }
        entry.state = OutboxState::Acked { lsn: ack.lsn };
        let new_state = entry.state;
        self.journal
            .update_outbox_state(self.scope, ack.op_id, new_state)?;
        self.refresh_connection_state();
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
                self.pending_snapshot = None;
                self.buffered_during_snapshot.clear();
                self.buffered_snapshot_bytes = 0;
                self.journal.revoke_document(self.scope, purge_on_revoke)?;
                if purge_on_revoke {
                    self.outbox.clear();
                }
                Ok(vec![ClientAction::CloseSocket { retryable: false }])
            }
            WireErrorCode::Denied
            | WireErrorCode::Protected
            | WireErrorCode::StaleEpoch
            | WireErrorCode::DuplicateConflict
            | WireErrorCode::BudgetExceeded
            | WireErrorCode::InvalidFrame
            | WireErrorCode::CorruptCheckpoint => {
                // If `DuplicateConflict` rejected a Yrs pure-deletion whose exact delete ranges
                // are already positively proved present in `committed_engine` AND carries no
                // other content, state, replay, or digest/peer problem, retire only that
                // superseded delete instead of stranding the outbox in `EditRejected`. Any
                // partly covered delete, mixed delete+insert, replay, or tampered/mismatched
                // entry stays strictly isolated (never dropped!).
                if code == WireErrorCode::DuplicateConflict && self.codec == Codec::YrsV1 {
                    if let Some(refused_id) = op_id {
                        let superseded = if let Some(entry) =
                            self.outbox.iter().find(|e| e.op_id == refused_id)
                        {
                            self.committed_engine
                                .checkpoint(Cut::Full)
                                .is_ok_and(|cp| self.is_superseded_yrs_pure_delete(entry, &cp))
                        } else {
                            false
                        };
                        if superseded {
                            self.journal.prune_outbox_entry(self.scope, refused_id)?;
                            self.outbox.retain(|e| e.op_id != refused_id);
                            self.shadowed_base_checkpoints.remove(&refused_id);
                            self.refresh_connection_state();
                            return Ok(Vec::new());
                        }
                    }
                }
                // Isolate the refused batch AND all dependent suffix batches, then rebuild
                // speculative live state cleanly over committed history (never drop user edits!).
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
                    self.post_diverge_replay = None;
                    self.rebuild_speculative_live()?;
                }
                self.refresh_connection_state();
                Ok(Vec::new())
            }
            WireErrorCode::SessionExpired => {
                // A1(c): Login/idle timeout is NOT access revocation! Keep ALL unsent edits
                // intact on this device and prompt the user to sign in again and reconnect.
                self.session_expired = true;
                self.on_disconnect();
                Ok(vec![ClientAction::CloseSocket { retryable: true }])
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
    ///
    /// Enforces the snapshot install barrier:
    /// - Rejects stale snapshot completions (older than `committed_lsn` or mismatched with
    ///   the active `pending_snapshot`).
    /// - Restores `cp` into a disposable engine, replays any contiguous buffered tail pairs
    ///   that arrived during fetch, persists checkpoint + contiguous tail durably, and then
    ///   publishes the new engine and cursor together.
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
        // Reject stale snapshot completions that would rewind committed state or disagree
        // with the active snapshot barrier.
        if expected.at_lsn < self.committed_lsn
            || (expected.at_lsn == self.committed_lsn && self.has_installed_snapshot)
        {
            return Err(JournalError::CorruptStorage);
        }
        if let Some(ref active) = self.pending_snapshot {
            if active.checkpoint_id != expected.checkpoint_id || active.at_lsn != expected.at_lsn {
                return Err(JournalError::CorruptStorage);
            }
        }

        // Verify restore + contiguous buffered tail in a disposable engine BEFORE touching storage.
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

        let mut contiguous_tail: Vec<(u64, BufferedSnapshotPair)> = Vec::new();
        let mut next_lsn = expected.at_lsn.saturating_add(1);
        while let Some(buf_pair) = self.buffered_during_snapshot.get(&next_lsn) {
            if buf_pair.epoch != self.epoch {
                break;
            }
            let Ok(mut probe) = clone_engine(cfg, self.caps, fresh_committed.as_mut()) else {
                break;
            };
            match probe.import(&buf_pair.raw) {
                Ok(applied) if !applied.pending => {
                    fresh_committed = probe;
                    contiguous_tail.push((next_lsn, buf_pair.clone()));
                    next_lsn = next_lsn.saturating_add(1);
                }
                _ => break,
            }
        }

        // Persist checkpoint + contiguous replayed tail durably.
        self.journal
            .save_committed_checkpoint_atomic(self.scope, expected.at_lsn, &cp)?;
        let mut final_lsn = expected.at_lsn;
        let mut covered_ops: BTreeMap<OperationId, Digest> = BTreeMap::new();
        for (lsn, buf_pair) in &contiguous_tail {
            let row = CommittedRemoteRow {
                lsn: *lsn,
                epoch: buf_pair.epoch,
                op_id: buf_pair.op_id,
                raw: buf_pair.raw.clone(),
            };
            self.journal
                .append_committed_remote_atomic(self.scope, &row)?;
            final_lsn = *lsn;
            covered_ops.insert(buf_pair.op_id, buf_pair.sha256);
        }

        // Capture pre-snapshot checkpoint for E3 if any active outbox entry may become hidden.
        let pre_snap_cp = if !self.outbox.is_empty() {
            self.committed_engine.checkpoint(Cut::Full).ok()
        } else {
            None
        };

        // Publish engine, cursor, and cleared barrier together.
        self.committed_engine = fresh_committed;
        self.committed_lsn = final_lsn;
        self.has_installed_snapshot = true;
        self.server_head_lsn = self.server_head_lsn.max(final_lsn);
        self.floor_lsn = self.floor_lsn.max(expected.at_lsn);
        self.pending_snapshot = None;
        self.buffered_during_snapshot
            .retain(|&lsn, _| lsn > final_lsn);
        self.buffered_snapshot_bytes = self
            .buffered_during_snapshot
            .values()
            .map(|p| p.raw.len())
            .sum();

        // Prune local outbox batches verified as covered by the snapshot or replayed tail.
        let mut to_prune = Vec::new();
        for entry in &self.outbox {
            let covered_by_ack = matches!(
                entry.state,
                OutboxState::Acked { lsn } | OutboxState::Confirmed { lsn } if lsn <= final_lsn
            );
            let covered_by_tail = covered_ops
                .get(&entry.op_id)
                .is_some_and(|d| *d == entry.digest);
            if covered_by_ack || covered_by_tail {
                to_prune.push(entry.op_id);
            }
        }
        if !to_prune.is_empty() {
            let snap_doc = self
                .committed_engine
                .project()
                .map_err(|_| JournalError::CorruptStorage)?;
            let mut shadowed_snap: Vec<OutboxEntry> = Vec::new();
            for op_id in &to_prune {
                if let Some(entry) = self.outbox.iter().find(|e| e.op_id == *op_id) {
                    let targets = intent_content_targets(&entry.intent);
                    if targets.iter().any(|t| !snap_doc.nodes.contains_key(t)) {
                        shadowed_snap.push(entry.clone());
                    }
                }
            }
            if !shadowed_snap.is_empty() {
                let base_cp = pre_snap_cp
                    .or_else(|| self.committed_engine.checkpoint(Cut::Full).ok())
                    .ok_or(JournalError::CorruptStorage)?;
                self.preserve_shadowed_edits_as_recovery_branch(
                    shadowed_snap,
                    base_cp,
                    self.last_activity_ms,
                )?;
            }
            for op_id in to_prune {
                if self.codec == Codec::YrsV1 {
                    if let Some(entry) = self.outbox.iter().find(|e| e.op_id == op_id) {
                        self.committed_local_delete_digests.insert(entry.digest);
                    }
                }
                self.journal.prune_outbox_entry(self.scope, op_id)?;
                self.outbox.retain(|e| e.op_id != op_id);
                self.shadowed_base_checkpoints.remove(&op_id);
            }
        }
        self.prune_superseded_yrs_pure_deletes()?;

        // B9 & D4: Merge same-epoch snapshot (even > 1 MiB!) + contiguous tail directly into
        // `live_engine` and `undo_oracle` via `import_snapshot_preserving_history` (not `restore`)
        // when no isolated outbox entries require a full rebuild, preserving per-actor undo/redo
        // history AND never ignoring an `undo_oracle` import failure!
        if self.isolated_op_ids().is_empty() && !cp.snapshot.is_empty() {
            if self.undo_oracle_synced {
                if let Some((_, ref mut log)) = self.post_diverge_replay {
                    let needed = 1 + contiguous_tail.len();
                    if log.len().saturating_add(needed) <= MAX_POST_DIVERGE_REPLAY_EVENTS {
                        log.push(PostDivergeEvent::Snapshot { cp: cp.clone() });
                        for (_, buf_pair) in &contiguous_tail {
                            if !self.undo_applied_local_op_ids.contains(&buf_pair.op_id) {
                                log.push(PostDivergeEvent::Remote {
                                    raw: buf_pair.raw.clone(),
                                });
                            }
                        }
                    } else {
                        self.post_diverge_replay = None;
                    }
                }
            }
            let mut merged_live = matches!(
                self.live_engine.import_snapshot_preserving_history(&cp),
                Ok(a) if !a.pending
            );
            if merged_live {
                for (_, buf_pair) in &contiguous_tail {
                    if !matches!(self.live_engine.import(&buf_pair.raw), Ok(a) if !a.pending) {
                        merged_live = false;
                        break;
                    }
                }
            }
            if !merged_live {
                self.rebuild_speculative_live()?;
            } else if self.undo_oracle_synced {
                let mut merged_oracle = matches!(
                    self.undo_oracle.import_snapshot_preserving_history(&cp),
                    Ok(a) if !a.pending
                );
                if merged_oracle {
                    for (_, buf_pair) in &contiguous_tail {
                        if !self.undo_applied_local_op_ids.contains(&buf_pair.op_id)
                            && !matches!(self.undo_oracle.import(&buf_pair.raw), Ok(a) if !a.pending)
                        {
                            merged_oracle = false;
                            break;
                        }
                    }
                }
                if merged_oracle {
                    let same_doc = match (self.undo_oracle.project(), self.live_engine.project()) {
                        (Ok(o), Ok(l)) => semantic_docs_equivalent(&o, &l),
                        _ => false,
                    };
                    if !same_doc {
                        merged_oracle = false;
                    }
                }
                if !merged_oracle {
                    if self.undo_oracle_clock_diverged {
                        self.resync_undo_oracle_from_live()?;
                    } else {
                        self.undo_oracle_synced = false;
                    }
                }
            }
        } else {
            self.rebuild_speculative_live()?;
        }
        self.refresh_connection_state();
        Ok(())
    }

    /// Complete a shallow epoch `RESET` atomically:
    /// 1. Validate the new-epoch checkpoint in fresh disposable engines FIRST.
    /// 2. Build the full [`RecoveryBranchRecord`] WITHOUT deleting `self.outbox`.
    /// 3. Allocate a fresh `PeerId` from `registry`.
    /// 4. Commit the recovery branch + new epoch/floor/peer/checkpoint + old outbox prune
    ///    in ONE atomic durable transaction (`commit_epoch_reset_atomic`). If this fails at
    ///    any stage, release the unused peer lease and leave ALL unsent edits untouched!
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

        // 1. Capture old base checkpoint and build full recovery branch WITHOUT deleting outbox.
        let old_base_cp = self
            .committed_engine
            .checkpoint(Cut::Full)
            .map_err(|_| JournalError::CorruptStorage)?;
        let branch = build_recovery_branch_record(
            self.scope.doc_id,
            branch_id,
            self.epoch,
            reset.current_epoch,
            now_ms,
            old_base_cp,
            self.outbox.clone(),
            reconciler,
        );

        // 2. Allocate fresh PeerId so old-epoch peer clocks are never reused on the new epoch.
        let writer_id = self.lease.writer_id().to_owned();
        let fresh_lease = registry
            .allocate_exclusive(self.scope.doc_id, writer_id)
            .map_err(|_| JournalError::CryptoFailed)?;
        let fresh_peer = fresh_lease.peer();

        // 3. Validate new-epoch checkpoint in disposable engines before mutating storage!
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: reset.current_epoch,
            peer: fresh_peer,
            manifest: new_epoch_cp.manifest,
        };
        let mut new_committed = match open_engine(cfg, self.caps) {
            Ok(e) => e,
            Err(_) => {
                registry.release(fresh_lease);
                return Err(JournalError::CorruptStorage);
            }
        };
        if new_committed.restore(&new_epoch_cp).is_err() {
            registry.release(fresh_lease);
            return Err(JournalError::CorruptStorage);
        }
        let mut new_live = match open_engine(cfg, self.caps) {
            Ok(e) => e,
            Err(_) => {
                registry.release(fresh_lease);
                return Err(JournalError::CorruptStorage);
            }
        };
        if new_live.restore(&new_epoch_cp).is_err() {
            registry.release(fresh_lease);
            return Err(JournalError::CorruptStorage);
        }

        let mut new_undo_oracle = match open_engine(cfg, self.caps) {
            Ok(e) => e,
            Err(_) => {
                registry.release(fresh_lease);
                return Err(JournalError::CorruptStorage);
            }
        };
        if new_undo_oracle.restore(&new_epoch_cp).is_err() {
            registry.release(fresh_lease);
            return Err(JournalError::CorruptStorage);
        }

        // 4. Atomically save recovery branch, install new epoch/checkpoint/peer, and prune
        //    old-epoch outbox. On failure, release fresh_lease and preserve every local edit!
        if let Err(err) = self.journal.commit_epoch_reset_atomic(
            self.scope,
            &branch,
            reset.current_epoch,
            reset.floor_lsn,
            fresh_peer,
            &new_epoch_cp,
        ) {
            registry.release(fresh_lease);
            return Err(err);
        }

        let old_epoch = self.epoch;
        let old_lease = core::mem::replace(&mut self.lease, fresh_lease);
        registry.release(old_lease);
        self.outbox.retain(|e| e.epoch > old_epoch);
        self.epoch = reset.current_epoch;
        self.floor_lsn = reset.floor_lsn;
        self.committed_lsn = reset.floor_lsn;
        self.server_head_lsn = reset.floor_lsn;
        self.manifest = new_epoch_cp.manifest;
        self.committed_engine = new_committed;
        self.live_engine = new_live;
        self.undo_oracle = new_undo_oracle;
        self.undo_oracle_synced = true;
        self.undo_oracle_clock_diverged = false;
        self.undo_applied_local_op_ids.clear();
        self.undo_oracle_has_history = false;
        self.undo_history_cleared = false;
        self.post_diverge_replay = None;
        self.pending_snapshot = None;
        self.buffered_during_snapshot.clear();
        self.buffered_snapshot_bytes = 0;
        self.has_installed_snapshot = true;
        let new_doc = self.committed_engine.project().ok();
        let has_unrecovered = branch
            .unsent_outbox
            .iter()
            .any(|e| !branch.reconciled_op_ids.contains_key(&e.op_id))
            || new_doc
                .as_ref()
                .is_some_and(|d| branch_has_shadowed_reconciled(&branch, d));
        self.used_recovery_branch_ids.insert(branch_id);
        if has_unrecovered || !self.has_unreviewed_recovery {
            self.last_recovery_branch = Some(branch.clone());
        }
        self.recovery_saved = true;
        self.has_unreviewed_recovery = self.has_unreviewed_recovery || has_unrecovered;
        self.shadowed_base_checkpoints.clear();
        self.recent_local_edits.clear();
        self.committed_local_delete_digests.clear();
        self.state = SyncState::Recovering;
        Ok(branch)
    }

    /// B2 & D3: Reapply selected reviewed intents from a specific durable recovery `branch_id`
    /// using their ORIGINAL intent indices as NEW authorized operations on the current epoch,
    /// storing `(branch_id, intent_index) -> op_id` in the SAME atomic journal transaction as
    /// the outbox entries.
    ///
    /// - Rejects `Uuid::nil()` `branch_id` so restarts can never silently collide on a nil key.
    /// - Replaying the exact same selection after a crash returns the stored `OperationId`s
    ///   with ZERO duplicate edits.
    /// - Replaying an overlapping selection reuses already-applied indices and applies ONLY
    ///   the newly selected indices.
    pub fn reapply_recovered_branch_selection(
        &mut self,
        branch_id: Uuid,
        role: DocumentRole,
        selected: Vec<(u32, Intent)>,
    ) -> Result<Vec<OperationId>, JournalError> {
        if branch_id.is_nil() {
            return Err(JournalError::CorruptStorage);
        }
        if self.revoked || !matches!(role, DocumentRole::Owner | DocumentRole::Editor) {
            return Err(JournalError::Revoked);
        }
        if self.quota_exhausted {
            return Err(JournalError::QuotaExhausted);
        }
        if selected.is_empty() {
            let committed_doc = self.committed_engine.project().ok();
            let has_shadowed = self
                .last_recovery_branch
                .as_ref()
                .filter(|b| b.branch_id == branch_id)
                .is_some_and(|b| {
                    committed_doc
                        .as_ref()
                        .is_some_and(|d| branch_has_shadowed_reconciled(b, d))
                });
            if !has_shadowed
                && self
                    .last_recovery_branch
                    .as_ref()
                    .is_none_or(|b| b.branch_id == branch_id)
            {
                self.recovery_saved = false;
                self.has_unreviewed_recovery = false;
            }
            self.state = SyncState::Live;
            return Ok(Vec::new());
        }

        let existing = self
            .journal
            .load_recovery_reapply_map(self.scope, branch_id)?;

        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        let mut probe_live = clone_engine(cfg, self.caps, self.live_engine.as_mut())
            .map_err(|_| JournalError::CorruptStorage)?;

        let prev_counter = self.lease.counter();
        let mut next_seq = self.next_local_seq;
        let mut max_engine_clock = 0u64;
        let mut new_indexed_entries = Vec::new();
        let mut result_op_ids = Vec::with_capacity(selected.len());
        let mut seen_in_call: BTreeMap<u32, OperationId> = BTreeMap::new();

        for (intent_index, intent) in selected {
            if let Some(&op_id) = existing
                .get(&intent_index)
                .or_else(|| seen_in_call.get(&intent_index))
            {
                result_op_ids.push(op_id);
                continue;
            }
            let origin = LocalOrigin {
                doc_id: self.scope.doc_id,
                account_id: self.scope.account_id,
                peer: self.lease.peer(),
                action_group: Uuid::nil(),
                source: maktab_protocol::collab::ActionSource::UserEdit,
                role,
            };
            let mut prepared = match probe_live.prepare_transact(origin, intent) {
                Ok(p) => p,
                Err(_) => {
                    self.lease.rollback_counter(prev_counter);
                    return Err(JournalError::IoFailed);
                }
            };
            let new_counter = self.lease.next_counter();
            let op_id = mint_op_id(self.scope.doc_id, self.lease.peer(), new_counter);
            prepared.batch.op_id = op_id;
            let digest = sha256_digest(&prepared.batch.raw);
            let intent_json = match serde_json::to_vec(&prepared.batch.intent) {
                Ok(v) => v,
                Err(_) => {
                    self.lease.rollback_counter(prev_counter);
                    return Err(JournalError::IoFailed);
                }
            };
            if OfferMetadata::from_parts(
                op_id,
                self.lease.peer(),
                prepared.batch.base.clone(),
                intent_json,
                prepared.batch.raw.len(),
                digest,
                self.policy_rev,
            )
            .and_then(|offer| validate_offer_server_broadcast_budget(&offer))
            .is_err()
            {
                self.lease.rollback_counter(prev_counter);
                return Err(JournalError::BudgetExceeded);
            }
            max_engine_clock = max_engine_clock.max(prepared.post_engine_clock);

            let entry = OutboxEntry {
                epoch: self.epoch,
                local_seq: next_seq,
                peer_counter: new_counter,
                op_id,
                peer: self.lease.peer(),
                base: prepared.batch.base.clone(),
                intent: prepared.batch.intent.clone(),
                raw: prepared.batch.raw.clone(),
                digest,
                state: OutboxState::Pending,
            };
            if probe_live.commit_prepared(prepared).is_err() {
                self.lease.rollback_counter(prev_counter);
                return Err(JournalError::CorruptStorage);
            }
            next_seq = next_seq.saturating_add(1);
            seen_in_call.insert(intent_index, op_id);
            result_op_ids.push(op_id);
            new_indexed_entries.push((intent_index, entry));
        }

        if !new_indexed_entries.is_empty() {
            let final_counter = self.lease.counter();
            if let Err(err) = self.journal.append_recovery_reapply_atomic(
                self.scope,
                branch_id,
                &new_indexed_entries,
                final_counter,
                max_engine_clock,
            ) {
                self.lease.rollback_counter(prev_counter);
                if err == JournalError::QuotaExhausted {
                    self.quota_exhausted = true;
                }
                return Err(err);
            }

            self.live_engine = probe_live;
            self.post_diverge_replay = None;
            self.next_local_seq = next_seq;
            // E1-style guard: start `undo_oracle` cleanly on the post-reapply document so
            // importing same-peer reapplied bytes into Loro's `UndoManager` can NEVER merge
            // recovered edits into a subsequent typing action's undo step!
            self.undo_oracle = clone_engine(cfg, self.caps, self.live_engine.as_mut())
                .map_err(|_| JournalError::CorruptStorage)?;
            self.undo_oracle_synced = true;
            self.undo_oracle_clock_diverged = false;
            self.undo_oracle_has_history = false;
            self.undo_applied_local_op_ids.clear();
            for (_, entry) in new_indexed_entries {
                self.undo_applied_local_op_ids.insert(entry.op_id);
                self.outbox.push(entry);
            }
        }
        let committed_doc = self.committed_engine.project().ok();
        let all_applied = self
            .last_recovery_branch
            .as_ref()
            .filter(|b| b.branch_id == branch_id)
            .map(|b| {
                let has_shadowed = committed_doc
                    .as_ref()
                    .is_some_and(|d| branch_has_shadowed_reconciled(b, d));
                if has_shadowed {
                    return false;
                }
                let unreconciled_count = b
                    .unsent_outbox
                    .iter()
                    .filter(|e| !b.reconciled_op_ids.contains_key(&e.op_id))
                    .count();
                let mut total_applied = existing.len();
                for &idx in seen_in_call.keys() {
                    if !existing.contains_key(&idx) {
                        total_applied += 1;
                    }
                }
                total_applied >= unreconciled_count
            })
            .unwrap_or(true);
        if all_applied {
            self.recovery_saved = false;
            self.has_unreviewed_recovery = false;
        } else {
            self.recovery_saved = true;
            self.has_unreviewed_recovery = true;
        }
        self.state = SyncState::Live;
        Ok(result_op_ids)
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

    /// Attempt to import raw remote bytes directly into the committed mirror — validates
    /// epoch/floor guard AND pre-validates in a disposable engine (rejecting both errors AND
    /// pending causal dependencies, B10) BEFORE touching storage or advancing `committed_lsn`.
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
        let mut probe = self
            .clone_committed_engine()
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        let applied = probe.import(raw).map_err(|_| WireErrorCode::InvalidFrame)?;
        if applied.pending {
            self.dropped_remote_changes = self.dropped_remote_changes.saturating_add(1);
            return Err(WireErrorCode::NeedBase);
        }
        let row = CommittedRemoteRow {
            lsn: incoming_lsn,
            epoch: incoming_epoch,
            op_id,
            raw: raw.to_vec(),
        };
        self.journal
            .append_committed_remote_atomic(self.scope, &row)
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        self.committed_engine = probe;
        self.committed_lsn = incoming_lsn;
        self.server_head_lsn = self.server_head_lsn.max(incoming_lsn);
        match self.live_engine.import(raw) {
            Ok(a) if !a.pending => {}
            _ => self
                .rebuild_speculative_live()
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?,
        }
        if !self.undo_applied_local_op_ids.contains(&op_id) && self.undo_oracle_synced {
            match self.undo_oracle.import(raw) {
                Ok(a) if !a.pending => {}
                _ if self.undo_oracle_clock_diverged => {
                    self.resync_undo_oracle_from_live()
                        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
                }
                _ => self.undo_oracle_synced = false,
            }
        }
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

    /// Strict guard for retiring a Yrs pure-deletion outbox entry as superseded by a concurrent
    /// collaborator's delete: requires exact epoch/peer/digest integrity, NOT a replay of an
    /// already-committed local delete, NOT already covered by `entry.base.frontier`, pure
    /// deletion-only (zero inserted items / zero causal deps / acyclic), and 100% of delete
    /// ranges covered by `committed_cp`.
    fn is_superseded_yrs_pure_delete(
        &self,
        entry: &OutboxEntry,
        committed_cp: &Checkpoint,
    ) -> bool {
        if self.codec != Codec::YrsV1
            || entry.epoch != self.epoch
            || entry.peer != self.lease.peer()
            || entry.raw.is_empty()
            || entry.digest != sha256_digest(&entry.raw)
            || self.committed_local_delete_digests.contains(&entry.digest)
        {
            return false;
        }
        yrs_update_is_superseded_pure_delete(&entry.base, committed_cp, &entry.raw).unwrap_or(false)
    }

    /// Retires Yrs pure-deletion outbox entries whose exact delete ranges are already positively
    /// proved present in `committed_engine` (e.g., a collaborator concurrently deleted the same
    /// character(s)), preventing spurious `DuplicateConflict` / stuck outbox entries while NEVER
    /// dropping any inserted item, partly covered delete, replay, or tampered/mismatched entry.
    fn prune_superseded_yrs_pure_deletes(&mut self) -> Result<(), JournalError> {
        if self.codec != Codec::YrsV1 || self.outbox.is_empty() {
            return Ok(());
        }
        let dup_code = WireErrorCode::DuplicateConflict as u16;
        let has_candidate = self.outbox.iter().any(|e| {
            e.epoch == self.epoch
                && (e.state.is_active_speculative()
                    || matches!(e.state, OutboxState::Isolated { reason_code } if reason_code == dup_code))
        });
        if !has_candidate {
            return Ok(());
        }
        let Ok(committed_cp) = self.committed_engine.checkpoint(Cut::Full) else {
            return Ok(());
        };
        let mut to_prune = Vec::new();
        for entry in &self.outbox {
            let eligible = entry.state.is_active_speculative()
                || matches!(entry.state, OutboxState::Isolated { reason_code } if reason_code == dup_code);
            if eligible && self.is_superseded_yrs_pure_delete(entry, &committed_cp) {
                to_prune.push(entry.op_id);
            }
        }
        for op_id in to_prune {
            self.journal.prune_outbox_entry(self.scope, op_id)?;
            self.outbox.retain(|e| e.op_id != op_id);
            self.shadowed_base_checkpoints.remove(&op_id);
        }
        Ok(())
    }

    fn refresh_connection_state(&mut self) {
        if matches!(
            self.state,
            SyncState::Offline | SyncState::Revoked | SyncState::Recovering
        ) {
            return;
        }
        if self.pending_snapshot.is_some() || self.committed_lsn < self.server_head_lsn {
            self.state = SyncState::CatchingUp;
        } else {
            self.state = SyncState::Live;
        }
    }

    fn allocate_unique_recovery_branch_id(&mut self) -> Uuid {
        next_unique_recovery_branch_id(
            self.scope.doc_id,
            &mut self.next_recovery_seq,
            &self.used_recovery_branch_ids,
        )
    }

    fn preserve_shadowed_edits_as_recovery_branch(
        &mut self,
        entries: Vec<OutboxEntry>,
        base_cp: Checkpoint,
        now_ms: u64,
    ) -> Result<(), JournalError> {
        let branch_id = self.allocate_unique_recovery_branch_id();
        let branch = RecoveryBranchRecord {
            branch_id,
            doc_id: self.scope.doc_id,
            old_epoch: self.epoch,
            new_epoch: self.epoch,
            created_at_ms: now_ms,
            old_base_checkpoint: base_cp,
            unsent_outbox: entries,
            reconciled_op_ids: BTreeMap::new(),
            unreconciled_op_ids: BTreeSet::new(),
        };
        self.journal.save_recovery_branch(self.scope, &branch)?;
        self.used_recovery_branch_ids.insert(branch_id);
        self.last_recovery_branch = Some(branch);
        self.recovery_saved = true;
        self.has_unreviewed_recovery = true;
        tracing::info!(
            name: "recovery.branch",
            epoch = u64::from(self.epoch),
            lsn = self.committed_lsn,
            outcome = "checkpointed",
            reason = "concurrent_delete",
        );
        Ok(())
    }

    fn clone_committed_engine(&mut self) -> Result<Box<dyn CollabEngine>, JournalError> {
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        clone_engine(cfg, self.caps, self.committed_engine.as_mut())
            .map_err(|_| JournalError::CorruptStorage)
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
        self.resync_undo_oracle_from_live()?;
        Ok(())
    }

    fn resync_undo_oracle_from_live(&mut self) -> Result<(), JournalError> {
        let cfg = EngineConfig {
            doc_id: self.scope.doc_id,
            codec: self.codec,
            schema: self.schema,
            epoch: self.epoch,
            peer: self.lease.peer(),
            manifest: self.manifest,
        };
        // Try replaying bounded post-divergence events over the `live_engine` checkpoint
        // captured at divergence time so every edit made AFTER divergence stays on the undo
        // stack with exact `live_engine` CRDT clocks (keeping history wherever possible!).
        let mut preserved_post_diverge_history = false;
        if let Some((base_cp, events)) = self.post_diverge_replay.take() {
            if !events.is_empty() {
                if let Ok(mut rebuilt) = open_engine(cfg, self.caps) {
                    let mut ok = base_cp.snapshot.is_empty() || rebuilt.restore(&base_cp).is_ok();
                    let mut replayed_undoable = false;
                    if ok {
                        for ev in events {
                            match ev {
                                PostDivergeEvent::Local { origin, intent } => {
                                    if origin.source.is_undoable() {
                                        if rebuilt.transact(origin, intent).is_ok() {
                                            replayed_undoable = true;
                                        } else {
                                            ok = false;
                                            break;
                                        }
                                    } else if rebuilt.transact(origin, intent).is_err() {
                                        ok = false;
                                        break;
                                    }
                                }
                                PostDivergeEvent::Remote { raw } => {
                                    if !matches!(rebuilt.import(&raw), Ok(a) if !a.pending) {
                                        ok = false;
                                        break;
                                    }
                                }
                                PostDivergeEvent::Snapshot { cp } => {
                                    if !matches!(
                                        rebuilt.import_snapshot_preserving_history(&cp),
                                        Ok(a) if !a.pending
                                    ) {
                                        ok = false;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if ok {
                        let exact_clocks =
                            rebuilt.stamp().vector == self.live_engine.stamp().vector;
                        let same = exact_clocks
                            && match (rebuilt.project(), self.live_engine.project()) {
                                (Ok(r), Ok(l)) => semantic_docs_equivalent(&r, &l),
                                _ => false,
                            };
                        if same {
                            self.undo_oracle = rebuilt;
                            preserved_post_diverge_history = true;
                            if self.undo_oracle_has_history {
                                self.undo_history_cleared = true;
                            }
                            self.undo_oracle_has_history = replayed_undoable;
                        }
                    }
                }
            }
        }
        if !preserved_post_diverge_history {
            self.undo_oracle =
                rebuild_live_engine(cfg, self.caps, self.committed_engine.as_mut(), &self.outbox)
                    .map_err(|_| JournalError::CorruptStorage)?;
            if self.undo_oracle_has_history {
                self.undo_history_cleared = true;
                tracing::info!(
                    name: "undo.history_cleared",
                    codec = self.codec.as_str(),
                    epoch = u64::from(self.epoch),
                    lsn = self.committed_lsn,
                    outcome = "reset",
                    reason = "clock_resync",
                );
            }
            self.undo_oracle_has_history = false;
        }
        self.undo_oracle_clock_diverged = false;
        self.undo_oracle_synced = true;
        self.undo_applied_local_op_ids.clear();
        Ok(())
    }
}

fn next_unique_recovery_branch_id(
    doc_id: maktab_protocol::DocumentId,
    next_recovery_seq: &mut u64,
    used_ids: &BTreeSet<Uuid>,
) -> Uuid {
    loop {
        let seq = *next_recovery_seq;
        *next_recovery_seq = next_recovery_seq.saturating_add(1);
        let candidate = Uuid::from_u128(
            (doc_id.0.as_u128() ^ 0x5EED_BA5E_0000_0000).wrapping_add(u128::from(seq)),
        );
        if !candidate.is_nil() && !used_ids.contains(&candidate) {
            return candidate;
        }
    }
}

fn branch_has_shadowed_reconciled(branch: &RecoveryBranchRecord, doc: &SemanticDoc) -> bool {
    branch.unsent_outbox.iter().any(|e| {
        branch.reconciled_op_ids.contains_key(&e.op_id)
            && intent_content_targets(&e.intent)
                .iter()
                .any(|t| !doc.nodes.contains_key(t))
    })
}

fn intent_content_targets(intent: &Intent) -> Vec<EntityId> {
    let mut targets = Vec::new();
    let mut deleted = BTreeSet::new();
    collect_content_targets(intent, &mut targets, &mut deleted);
    targets.retain(|id| !deleted.contains(id));
    targets
}

fn collect_content_targets(
    intent: &Intent,
    targets: &mut Vec<EntityId>,
    deleted: &mut BTreeSet<EntityId>,
) {
    match intent {
        Intent::TextInsert { target, .. } | Intent::TextMark { target, .. } => {
            if !targets.contains(target) {
                targets.push(*target);
            }
        }
        Intent::SetAttr { id, .. } => {
            if !targets.contains(id) {
                targets.push(*id);
            }
        }
        Intent::MoveNode { id, .. } => {
            if !targets.contains(id) {
                targets.push(*id);
            }
        }
        Intent::CreateNode {
            id,
            parent: Some(_),
            ..
        } => {
            if !targets.contains(id) {
                targets.push(*id);
            }
        }
        Intent::DeleteNode { id } => {
            deleted.insert(*id);
        }
        Intent::Compound(items) => {
            for item in items {
                collect_content_targets(item, targets, deleted);
            }
        }
        _ => {}
    }
}

fn intent_deleted_nodes(intent: &Intent) -> Vec<EntityId> {
    let mut out = Vec::new();
    collect_deleted_nodes(intent, &mut out);
    out
}

fn collect_deleted_nodes(intent: &Intent, out: &mut Vec<EntityId>) {
    match intent {
        Intent::DeleteNode { id } => {
            if !out.contains(id) {
                out.push(*id);
            }
        }
        Intent::Compound(items) => {
            for item in items {
                collect_deleted_nodes(item, out);
            }
        }
        _ => {}
    }
}

fn clone_engine(
    cfg: EngineConfig,
    caps: EngineCapabilities,
    source: &mut dyn CollabEngine,
) -> Result<Box<dyn CollabEngine>, CollabError> {
    let cp = source.checkpoint(Cut::Full)?;
    let mut cloned = open_engine(cfg, caps)?;
    if !cp.snapshot.is_empty() {
        cloned.restore(&cp)?;
    }
    Ok(cloned)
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
    let mut replayed_any = false;
    for entry in outbox {
        if entry.epoch == cfg.epoch
            && entry.state.is_active_speculative()
            && !entry.raw.is_empty()
            && live.import(&entry.raw).is_ok()
        {
            replayed_any = true;
        }
    }
    // E1: Start undo capture cleanly on the fully rebuilt document AFTER all replayed pending
    // outbox operations so a subsequent undo can NEVER delete pre-restart saved work!
    if replayed_any {
        let rebuilt_cp = live.checkpoint(Cut::Full)?;
        let mut fresh = open_engine(cfg, caps)?;
        if !rebuilt_cp.snapshot.is_empty() {
            fresh.restore(&rebuilt_cp)?;
        }
        return Ok(fresh);
    }
    Ok(live)
}

fn map_undo_err(err: CollabError, history_cleared: bool) -> JournalError {
    match err {
        CollabError::PermissionDenied => JournalError::Revoked,
        CollabError::BlockedUndo {
            reason: UndoBlockReason::EmptyStack,
        } => {
            if history_cleared {
                JournalError::UndoHistoryCleared
            } else {
                JournalError::UndoStackEmpty
            }
        }
        CollabError::BlockedUndo { reason } => JournalError::UndoBlocked(reason),
        CollabError::BudgetExceeded => JournalError::BudgetExceeded,
        _ => JournalError::CorruptStorage,
    }
}

fn sha256_digest(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let out: [u8; 32] = hasher.finalize().into();
    Digest(out)
}

/// Compare two `SemanticDoc`s for undo-oracle lockstep verification: compares all live nodes,
/// document metadata, live-node rich-text runs (treating absent key and empty `Vec` as
/// equivalent, since native CRDT undo can remove an empty `texts_registry` key while typed
/// `TextDelete` retains it), and lists (likewise treating absent and empty `Vec` as equal).
fn semantic_docs_equivalent(a: &SemanticDoc, b: &SemanticDoc) -> bool {
    if a.nodes != b.nodes || a.metadata != b.metadata {
        return false;
    }
    for id in a.nodes.keys() {
        let ra = a.texts.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let rb = b.texts.get(id).map(Vec::as_slice).unwrap_or(&[]);
        if ra != rb {
            return false;
        }
    }
    for id in a.lists.keys().chain(b.lists.keys()) {
        let la = a.lists.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let lb = b.lists.get(id).map(Vec::as_slice).unwrap_or(&[]);
        if la != lb {
            return false;
        }
    }
    true
}

fn intent_exceeds_single_op_budget(intent: &Intent) -> bool {
    const SAFE_SINGLE_CHARS: usize = 24 * 1024;
    match intent {
        Intent::TextInsert { text, .. } => text.len() > SAFE_SINGLE_CHARS,
        Intent::TextDelete { len, .. } => (*len as usize) > MAX_UPDATE_FRAME_BYTES / 2,
        Intent::Compound(items) => {
            items.len() > 256 || items.iter().any(intent_exceeds_single_op_budget)
        }
        _ => false,
    }
}

/// D5: Split large `TextInsert`, `TextDelete`, or `Compound` intents into sequential
/// sub-intents that stay within BOTH `max_chunk_bytes` (server-broadcast OFFER CBOR cap)
/// AND `max_chunk_chars` (`MAX_EXPANDED_OPS = 4_096` per admitted batch).
fn split_intent_for_offer_budget(
    intent: &Intent,
    max_chunk_bytes: usize,
    max_chunk_chars: usize,
) -> Vec<Intent> {
    let mut flat = Vec::new();
    flatten_and_split_intent(intent, max_chunk_bytes, max_chunk_chars, &mut flat);
    if flat.len() <= 1 {
        return flat;
    }
    let mut batches: Vec<Intent> = Vec::new();
    let mut current: Vec<Intent> = Vec::new();
    let mut current_chars = 0usize;
    for item in flat {
        let item_chars = match &item {
            Intent::TextInsert { text, .. } => text.chars().count(),
            Intent::TextDelete { len, .. } => *len as usize,
            _ => 8,
        };
        if !current.is_empty() {
            let mut candidate = current.clone();
            candidate.push(item.clone());
            let candidate_len = serde_json::to_vec(&Intent::Compound(candidate))
                .map(|v| v.len())
                .unwrap_or(usize::MAX);
            if candidate_len > max_chunk_bytes
                || current_chars.saturating_add(item_chars) > max_chunk_chars
            {
                batches.push(if current.len() == 1 {
                    current.pop().unwrap()
                } else {
                    Intent::Compound(core::mem::take(&mut current))
                });
                current_chars = 0;
            }
        }
        current_chars = current_chars.saturating_add(item_chars);
        current.push(item);
    }
    if !current.is_empty() {
        batches.push(if current.len() == 1 {
            current.pop().unwrap()
        } else {
            Intent::Compound(current)
        });
    }
    batches
}

fn flatten_and_split_intent(
    intent: &Intent,
    max_chunk_bytes: usize,
    max_chunk_chars: usize,
    out: &mut Vec<Intent>,
) {
    match intent {
        Intent::Compound(items) => {
            for item in items {
                flatten_and_split_intent(item, max_chunk_bytes, max_chunk_chars, out);
            }
        }
        Intent::TextInsert { target, pos, text } => {
            let max_chars = max_chunk_chars.max(1);
            if text.len() <= max_chunk_bytes && text.chars().count() <= max_chars {
                out.push(intent.clone());
                return;
            }
            let mut cur_pos = *pos;
            let mut start = 0usize;
            while start < text.len() {
                let mut end = start;
                let mut char_count = 0usize;
                for (rel_idx, ch) in text[start..].char_indices() {
                    let next_end = start + rel_idx + ch.len_utf8();
                    if char_count > 0
                        && (next_end - start > max_chunk_bytes || char_count >= max_chars)
                    {
                        break;
                    }
                    end = next_end;
                    char_count += 1;
                }
                if end == start {
                    break;
                }
                let piece = &text[start..end];
                out.push(Intent::TextInsert {
                    target: *target,
                    pos: cur_pos,
                    text: piece.to_owned(),
                });
                cur_pos = cur_pos.saturating_add(char_count as u32);
                start = end;
            }
        }
        Intent::TextDelete { target, pos, len } => {
            let max_chars = (max_chunk_chars.max(1)) as u32;
            let mut remaining = *len;
            while remaining > 0 {
                let step = remaining.min(max_chars);
                out.push(Intent::TextDelete {
                    target: *target,
                    pos: *pos,
                    len: step,
                });
                remaining -= step;
            }
        }
        other => out.push(other.clone()),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::journal::{sqlite::SqliteJournal, JournalCipherKey};
    use maktab_crypto::OsRandom;
    use maktab_protocol::collab::{
        ErrorPayload, WelcomePayload, WireLimits, COLLAB_SCHEMA_VERSION,
    };
    use maktab_protocol::{ActorId, DocumentId, HomeRegion, KeyId};
    use std::sync::Arc;

    /// Condition (1c) client-side isolation test: a replayed Yrs pure delete (same raw bytes
    /// already committed by this client under an earlier `op_id`, even with the original
    /// pre-delete `base`!) OR a pure delete with a tampered digest / wrong peer MUST stay
    /// strictly isolated (`Isolated { DuplicateConflict }` / `SaveStatus::EditRejected`) and
    /// MUST NEVER be silently pruned as a superseded concurrent delete.
    #[test]
    fn yrs_superseded_delete_client_replay_and_tampered_digest_stay_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("replay_iso.sqlite");
        let scope = JournalScope {
            account_id: ActorId(Uuid::from_u128(0xAA01)),
            region: HomeRegion::MeKsa,
            doc_id: DocumentId(Uuid::from_u128(0xDD01)),
        };
        let key = JournalCipherKey::new(KeyId(Uuid::from_u128(0xBB01)), [0x5Au8; 32]);
        let journal = SqliteJournal::open(&db_path, key, Arc::new(OsRandom), None).unwrap();
        let mut reg = PeerRegistry::new();
        let lease = reg.allocate_exclusive(scope.doc_id, "test-writer").unwrap();
        let peer = lease.peer();
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let manifest = Digest([0x11u8; 32]);
        let mut client = SyncClient::open(
            scope,
            Codec::YrsV1,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xCC01),
            caps,
            lease,
            journal,
        )
        .unwrap();

        // Connect cleanly with WELCOME at head=0.
        let _hello = client.begin_connect(100, false).unwrap();
        let welcome = encode_frame(
            scope.doc_id,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0x5E01),
                codec: Codec::YrsV1,
                schema: COLLAB_SCHEMA_VERSION,
                vector: Vec::new(),
                floor_lsn: 0,
                head_lsn: 0,
                generation: 1,
                heartbeat_ms: 10_000,
                limits: WireLimits::default(),
            }),
        )
        .unwrap();
        client.on_server_binary(&welcome, 110, false).unwrap();

        // 1. Create paragraph "ab" and echo it at LSN 1.
        let p = EntityId(Uuid::from_u128(0xE001));
        let origin = LocalOrigin {
            doc_id: scope.doc_id,
            account_id: scope.account_id,
            peer,
            action_group: Uuid::from_u128(0x1001),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        let b1 = client
            .apply_local_edit(
                origin,
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: p,
                        parent: None,
                        index: None,
                        node_kind: "paragraph".into(),
                        attrs: BTreeMap::new(),
                    },
                    Intent::TextInsert {
                        target: p,
                        pos: 0,
                        text: "ab".into(),
                    },
                ]),
            )
            .unwrap();
        let mut offer1 = OfferMetadata::from_parts(
            b1.op_id,
            peer,
            b1.base.clone(),
            serde_json::to_vec(&b1.intent).unwrap(),
            b1.raw.len(),
            sha256_digest(&b1.raw),
            1,
        )
        .unwrap();
        offer1.actor = Some(scope.account_id);
        offer1.lsn = Some(1);
        let f_o1 = encode_frame(scope.doc_id, 1, 2, &FrameBody::Offer(offer1)).unwrap();
        let f_u1 = encode_frame(scope.doc_id, 1, 3, &FrameBody::Update(b1.raw.clone())).unwrap();
        client.on_server_binary(&f_o1, 120, false).unwrap();
        client.on_server_binary(&f_u1, 121, false).unwrap();

        // 2. Delete 'a' (`b2`) and echo it at LSN 2 (populates `committed_local_delete_digests`).
        let del_origin = LocalOrigin {
            action_group: Uuid::from_u128(0x1002),
            ..origin
        };
        let b2 = client
            .apply_local_edit(
                del_origin,
                Intent::TextDelete {
                    target: p,
                    pos: 0,
                    len: 1,
                },
            )
            .unwrap();
        let del_digest = sha256_digest(&b2.raw);
        let mut offer2 = OfferMetadata::from_parts(
            b2.op_id,
            peer,
            b2.base.clone(),
            serde_json::to_vec(&b2.intent).unwrap(),
            b2.raw.len(),
            del_digest,
            1,
        )
        .unwrap();
        offer2.actor = Some(scope.account_id);
        offer2.lsn = Some(2);
        let f_o2 = encode_frame(scope.doc_id, 1, 4, &FrameBody::Offer(offer2)).unwrap();
        let f_u2 = encode_frame(scope.doc_id, 1, 5, &FrameBody::Update(b2.raw.clone())).unwrap();
        client.on_server_binary(&f_o2, 130, false).unwrap();
        client.on_server_binary(&f_u2, 131, false).unwrap();
        assert_eq!(client.save_status(), SaveStatus::Synced);

        // 3. Inject a REPLAYED outbox entry carrying the exact same raw delete bytes (even
        //    with the pre-delete `b2.base`) under a fresh `replay_op_id`, plus a TAMPERED-DIGEST
        //    entry under `tampered_op_id`. Both MUST stay isolated on `DuplicateConflict`!
        let replay_op_id = mint_op_id(scope.doc_id, peer, 9_001);
        let replay_entry = OutboxEntry {
            epoch: 1,
            local_seq: 9_001,
            peer_counter: 9_001,
            op_id: replay_op_id,
            peer,
            base: b2.base.clone(),
            intent: b2.intent.clone(),
            raw: b2.raw.clone(),
            digest: del_digest,
            state: OutboxState::Pending,
        };
        client
            .journal
            .append_outbox_atomic(scope, &replay_entry, 9_001, 2)
            .unwrap();
        client.outbox.push(replay_entry);

        let dup_replay = encode_frame(
            scope.doc_id,
            1,
            6,
            &FrameBody::Error(ErrorPayload {
                code: WireErrorCode::DuplicateConflict,
                op_id: Some(replay_op_id),
                retryable: false,
                policy_rev: Some(1),
            }),
        )
        .unwrap();
        client.on_server_binary(&dup_replay, 140, false).unwrap();
        assert!(
            client.isolated_op_ids().contains(&replay_op_id),
            "replayed Yrs pure delete MUST stay isolated on DuplicateConflict, NEVER pruned!"
        );
        assert_eq!(client.save_status(), SaveStatus::EditRejected);

        // Also verify a tampered digest on a covered delete is NEVER treated as superseded.
        let committed_cp = client.persist_local_checkpoint().unwrap();
        // Remove the replay guard to exercise the digest and peer checks independently.
        assert!(client.committed_local_delete_digests.remove(&del_digest));
        let mut tampered = OutboxEntry {
            epoch: 1,
            local_seq: 9_002,
            peer_counter: 9_002,
            op_id: mint_op_id(scope.doc_id, peer, 9_002),
            peer,
            base: b2.base.clone(),
            intent: b2.intent.clone(),
            raw: b2.raw.clone(),
            digest: Digest([0xFFu8; 32]),
            state: OutboxState::Pending,
        };
        assert!(
            !client.is_superseded_yrs_pure_delete(&tampered, &committed_cp),
            "tampered digest must NEVER pass is_superseded_yrs_pure_delete"
        );
        // Wrong peer must also be rejected even if digest matched.
        tampered.digest = del_digest;
        assert!(client.is_superseded_yrs_pure_delete(&tampered, &committed_cp));
        tampered.peer = PeerId(peer.0 ^ 1);
        assert!(
            !client.is_superseded_yrs_pure_delete(&tampered, &committed_cp),
            "wrong peer must NEVER pass is_superseded_yrs_pure_delete"
        );
    }
}
