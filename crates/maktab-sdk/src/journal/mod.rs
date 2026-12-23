//! Encrypted offline collaboration journals (`S05-02`):
//! - Native: SQLite WAL ([`sqlite::SqliteJournal`])
//! - Web: atomic IndexedDB metadata + verified immutable OPFS objects
//!   ([`indexed_db::IndexedDbOpfsJournal`] + [`opfs`])
//!
//! Every checkpoint, pending sidecar, outbox entry, remote tail row, and recovery branch
//! is authenticated-encrypted under a per-account/region/document context using
//! `maktab_crypto::envelope` (`MKS1`). No plaintext document bytes touch disk or browser
//! storage.

pub mod indexed_db;
pub mod opfs;
#[cfg(not(target_arch = "wasm32"))]
pub mod sqlite;

use maktab_crypto::envelope::{open, seal, StandardContext};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    Checkpoint, CollabError, CorruptInputCode, Digest, Intent, PeerId, Stamp, UndoBlockReason,
    WireErrorCode,
};
use maktab_protocol::objects::{ObjectScope, Purpose, SALT_BYTES, STANDARD_SCHEMA_VER};
use maktab_protocol::{
    ActorId, DocumentId, HomeRegion, KeyId, ObjectId, OperationId, TenantId, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Default writer lease duration (ms) for expiring fenced journal leases.
pub const JOURNAL_WRITER_LEASE_TTL_MS: u64 = 15_000;

/// Per-account, region, and document isolation key for local offline storage.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct JournalScope {
    pub account_id: ActorId,
    pub region: HomeRegion,
    pub doc_id: DocumentId,
}

/// Device-protected encryption key material for local offline journals.
/// Zeroized on drop so raw symmetric key bytes are scrubbed from memory.
#[derive(Clone)]
pub struct JournalCipherKey {
    pub key_id: KeyId,
    key: Zeroizing<[u8; 32]>,
}

impl JournalCipherKey {
    pub fn new(key_id: KeyId, key: [u8; 32]) -> Self {
        Self {
            key_id,
            key: Zeroizing::new(key),
        }
    }

    pub fn key_bytes(&self) -> &[u8; 32] {
        &self.key
    }
}

impl core::fmt::Debug for JournalCipherKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("JournalCipherKey")
            .field("key_id", &self.key_id)
            .field("key", &"[redacted]")
            .finish()
    }
}

/// Sub-domain separating encrypted journal payload types so ciphertexts cannot be swapped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JournalRecordKind {
    CommittedCheckpoint,
    PendingSidecar,
    OutboxEntry,
    RemoteTail,
    RecoveryBranch,
}

impl JournalRecordKind {
    const fn domain(self) -> &'static [u8] {
        match self {
            Self::CommittedCheckpoint => b"maktab.journal.checkpoint.v1",
            Self::PendingSidecar => b"maktab.journal.pending.v1",
            Self::OutboxEntry => b"maktab.journal.outbox.v1",
            Self::RemoteTail => b"maktab.journal.remote.v1",
            Self::RecoveryBranch => b"maktab.journal.recovery.v1",
        }
    }

    const fn purpose(self) -> Purpose {
        match self {
            Self::CommittedCheckpoint | Self::PendingSidecar | Self::RecoveryBranch => {
                Purpose::Snapshot
            }
            Self::OutboxEntry | Self::RemoteTail => Purpose::CrdtUpdate,
        }
    }
}

/// Typed offline journal errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JournalError {
    /// Device or browser storage quota was exhausted; caller MUST surface unsaved state
    /// and block further edits until storage recovers or an authorized copy is saved.
    QuotaExhausted,
    /// Own checkpoint, journal, or OPFS object is missing or failed authentication/digest
    /// verification. Never hidden.
    CorruptStorage,
    /// Another tab or writer process holds the active local writer lease.
    LeaseConflict,
    /// Document cache was locked or purged due to access revocation.
    Revoked,
    /// Edit or wire frame exceeds protocol control/update frame size limits.
    BudgetExceeded,
    /// Local undo or redo stack is empty.
    UndoStackEmpty,
    /// Local undo history was cleared by a prior clock-divergence resync or epoch transition.
    UndoHistoryCleared,
    /// Local undo or redo was blocked by selective-undo policy (e.g. concurrent foreign content).
    UndoBlocked(UndoBlockReason),
    /// Underlying SQLite/IDB/OPFS I/O error.
    IoFailed,
    /// Encryption/randomness failure.
    CryptoFailed,
}

impl From<JournalError> for CollabError {
    fn from(err: JournalError) -> Self {
        match err {
            JournalError::CorruptStorage => CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            },
            JournalError::Revoked => CollabError::PermissionDenied,
            JournalError::BudgetExceeded => CollabError::BudgetExceeded,
            JournalError::UndoStackEmpty => CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack,
            },
            JournalError::UndoHistoryCleared => CollabError::BlockedUndo {
                reason: UndoBlockReason::EpochChanged,
            },
            JournalError::UndoBlocked(reason) => CollabError::BlockedUndo { reason },
            JournalError::QuotaExhausted | JournalError::IoFailed | JournalError::LeaseConflict => {
                CollabError::StorageFailed
            }
            JournalError::CryptoFailed => CollabError::EntropyUnavailable,
        }
    }
}

/// Lifecycle state of one local outbox batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxState {
    /// Durably saved on device, not yet acknowledged by home-region server.
    Pending,
    /// Server emitted `ACK` (durable in WAL), awaiting committed echo or covering snapshot.
    Acked { lsn: u64 },
    /// Covered by committed echo or verified snapshot; eligible for pruning.
    Confirmed { lsn: u64 },
    /// Refused (`Denied`, `Protected`, or `StaleEpoch`) and isolated from live speculative state.
    Isolated { reason_code: u16 },
}

impl OutboxState {
    pub fn isolated(code: WireErrorCode) -> Self {
        let idx = WireErrorCode::ALL
            .iter()
            .position(|c| *c == code)
            .unwrap_or(0) as u16;
        Self::Isolated { reason_code: idx }
    }

    pub const fn is_active_speculative(self) -> bool {
        matches!(self, Self::Pending | Self::Acked { .. })
    }
}

/// Ordered local outbox entry stored durably before acknowledging "Saved on device".
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutboxEntry {
    pub epoch: u32,
    pub local_seq: u64,
    #[serde(default)]
    pub peer_counter: u64,
    pub op_id: OperationId,
    pub peer: PeerId,
    pub base: Stamp,
    pub intent: Intent,
    pub raw: Vec<u8>,
    pub digest: Digest,
    pub state: OutboxState,
}

/// Contiguous inbound committed remote row stored alongside the committed cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommittedRemoteRow {
    pub lsn: u64,
    pub epoch: u32,
    pub op_id: OperationId,
    pub raw: Vec<u8>,
}

/// Access-controlled recovery branch created on shallow epoch mismatch (`RESET`) or
/// pre-compaction `NEED(MissingBase)`.
///
/// Preserves the ENTIRE original `unsent_outbox` so causal reconstruction never drops
/// dependencies of later entries, while tracking which operations were confirmed
/// committed on the server (`reconciled_op_ids`) and which could not be checked due to
/// network/server unavailability (`unreconciled_op_ids`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RecoveryBranchRecord {
    pub branch_id: Uuid,
    pub doc_id: DocumentId,
    pub old_epoch: u32,
    pub new_epoch: u32,
    pub created_at_ms: u64,
    pub old_base_checkpoint: Checkpoint,
    pub unsent_outbox: Vec<OutboxEntry>,
    pub reconciled_op_ids: BTreeMap<OperationId, u64>,
    #[serde(default)]
    pub unreconciled_op_ids: BTreeSet<OperationId>,
}

/// Full recovered durable local state for one `(account_id, region, doc_id)`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurableDocState {
    pub scope: JournalScope,
    pub epoch: u32,
    pub committed_lsn: u64,
    pub peer: PeerId,
    pub peer_counter: u64,
    pub max_engine_clock: u64,
    pub writer_lease: Option<Uuid>,
    pub lease_fence: u64,
    /// Log position authenticated with the checkpoint, independent of the tail cursor.
    pub checkpoint_lsn: Option<u64>,
    pub committed_checkpoint: Option<Checkpoint>,
    pub remote_tail: Vec<CommittedRemoteRow>,
    pub outbox: Vec<OutboxEntry>,
    pub revoked: bool,
}

fn derived_journal_context(
    key: &JournalCipherKey,
    scope: JournalScope,
    epoch: u32,
    kind: JournalRecordKind,
    seq: u64,
) -> StandardContext {
    let mut seed = Vec::with_capacity(kind.domain().len() + 36);
    seed.extend_from_slice(kind.domain());
    seed.extend_from_slice(scope.account_id.0.as_bytes());
    seed.extend_from_slice(scope.doc_id.0.as_bytes());
    seed.extend_from_slice(&epoch.to_be_bytes());
    let digest = maktab_crypto::sha256(&seed);
    let mut obj = [0u8; 16];
    obj.copy_from_slice(&digest[..16]);

    StandardContext {
        region: scope.region,
        dek_id: key.key_id,
        scope: ObjectScope {
            tenant_id: TenantId(scope.account_id.0),
            workspace_id: WorkspaceId(scope.doc_id.0),
            object_id: ObjectId(Uuid::from_bytes(obj)),
            version: seq.max(1),
            purpose: kind.purpose(),
            schema_ver: STANDARD_SCHEMA_VER,
        },
    }
}

/// Seal a local journal record into an authenticated `MKS1` envelope bound to
/// `(account_id, region, doc_id, epoch, kind, seq)`.
pub fn seal_journal_blob(
    key: &JournalCipherKey,
    rng: &dyn SecureRandom,
    scope: JournalScope,
    epoch: u32,
    kind: JournalRecordKind,
    seq: u64,
    plaintext: &[u8],
) -> Result<Vec<u8>, JournalError> {
    let salt_vec = rng
        .generate(SALT_BYTES)
        .map_err(|_| JournalError::CryptoFailed)?;
    let salt: [u8; SALT_BYTES] = salt_vec
        .try_into()
        .map_err(|_| JournalError::CryptoFailed)?;
    let ctx = derived_journal_context(key, scope, epoch, kind, seq);
    seal(&ctx, key.key_bytes(), &salt, plaintext).map_err(|_| JournalError::CryptoFailed)
}

/// Open and authenticate a local journal record. Any context mismatch or byte corruption
/// returns `Err(JournalError::CorruptStorage)`.
pub fn open_journal_blob(
    key: &JournalCipherKey,
    scope: JournalScope,
    epoch: u32,
    kind: JournalRecordKind,
    seq: u64,
    sealed: &[u8],
) -> Result<Vec<u8>, JournalError> {
    let ctx = derived_journal_context(key, scope, epoch, kind, seq);
    let opened = open(&ctx, key.key_bytes(), sealed).map_err(|_| JournalError::CorruptStorage)?;
    Ok(opened.to_vec())
}

/// Encrypted client-side durable journal contract implemented by both SQLite WAL (native)
/// and atomic IndexedDB + OPFS (web).
pub trait OfflineJournal {
    /// Load durable state for `scope`. Damage to own checkpoint or journal returns
    /// `Err(JournalError::CorruptStorage)`.
    fn load_doc(&self, scope: JournalScope) -> Result<Option<DurableDocState>, JournalError>;

    /// Initialize or update peer/epoch metadata for `scope`.
    fn save_doc_meta(
        &mut self,
        scope: JournalScope,
        epoch: u32,
        committed_lsn: u64,
        peer: PeerId,
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError>;

    /// Acquire exclusive writer lease for a tab/window (prevents two-tab peer collisions).
    fn acquire_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError>;

    /// Release exclusive writer lease.
    fn release_writer_lease(
        &mut self,
        scope: JournalScope,
        lease_id: Uuid,
    ) -> Result<(), JournalError>;

    /// Atomically append an encrypted outbox batch together with the new `peer_counter`
    /// and `max_engine_clock`. Caller marks "Saved on device" ONLY after `Ok(())`.
    fn append_outbox_atomic(
        &mut self,
        scope: JournalScope,
        entry: &OutboxEntry,
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError>;

    /// Atomically append multiple encrypted outbox batches together with the final
    /// `peer_counter` and `max_engine_clock` in ONE durable transaction so partial
    /// multi-intent operations (such as recovery reapply) never duplicate on retry.
    fn append_outbox_batch_atomic(
        &mut self,
        scope: JournalScope,
        entries: &[OutboxEntry],
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError>;

    /// B2: Load persisted `(intent_index -> op_id)` recovery reapply mappings for `branch_id`.
    fn load_recovery_reapply_map(
        &self,
        scope: JournalScope,
        branch_id: Uuid,
    ) -> Result<BTreeMap<u32, OperationId>, JournalError>;

    /// B2: Atomically persist recovery-reapplied outbox entries TOGETHER with their
    /// `(branch_id, intent_index) -> op_id` links and updated peer counters in ONE durable
    /// transaction so a crash after commit never duplicates reapplied edits.
    fn append_recovery_reapply_atomic(
        &mut self,
        scope: JournalScope,
        branch_id: Uuid,
        indexed_entries: &[(u32, OutboxEntry)],
        peer_counter: u64,
        max_engine_clock: u64,
    ) -> Result<(), JournalError>;

    /// Update the state (`Acked`, `Confirmed`, `Isolated`) of a local outbox entry.
    fn update_outbox_state(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
        state: OutboxState,
    ) -> Result<(), JournalError>;

    /// Prune a confirmed outbox entry after its committed echo or a verified covering snapshot.
    fn prune_outbox_entry(
        &mut self,
        scope: JournalScope,
        op_id: OperationId,
    ) -> Result<(), JournalError>;

    /// Atomically store a contiguous inbound committed row and advance `committed_lsn`.
    /// Duplicate already-applied LSNs are no-ops; gaps return `Err(JournalError::CorruptStorage)`.
    fn append_committed_remote_atomic(
        &mut self,
        scope: JournalScope,
        row: &CommittedRemoteRow,
    ) -> Result<(), JournalError>;

    /// Atomically store a contiguous inbound committed row, advance `committed_lsn`, AND
    /// prune a matching covered local outbox entry in ONE durable transaction so a crash
    /// between echo commit and outbox pruning cannot strand an already-committed operation.
    fn append_committed_remote_and_prune_outbox_atomic(
        &mut self,
        scope: JournalScope,
        row: &CommittedRemoteRow,
        prune_op_id: Option<OperationId>,
    ) -> Result<(), JournalError>;

    /// Atomically install a verified committed checkpoint + optional pending sidecar at `at_lsn`,
    /// clearing any older pending sidecar when `cp.pending.is_none()` and pruning covered remote tail.
    fn save_committed_checkpoint_atomic(
        &mut self,
        scope: JournalScope,
        at_lsn: u64,
        cp: &Checkpoint,
    ) -> Result<(), JournalError>;

    /// Persist an encrypted, access-controlled recovery branch on epoch mismatch (`RESET`).
    fn save_recovery_branch(
        &mut self,
        scope: JournalScope,
        branch: &RecoveryBranchRecord,
    ) -> Result<(), JournalError>;

    /// Atomically commit a shallow epoch transition: persist the full encrypted recovery
    /// branch, install the new-epoch checkpoint + fresh `PeerId` + `new_floor_lsn`, and
    /// prune old-epoch outbox & remote tail in ONE atomic durable transaction.
    ///
    /// If any step fails, ZERO old-epoch outbox entries are removed and the pre-reset
    /// state remains completely intact for retry or reload.
    fn commit_epoch_reset_atomic(
        &mut self,
        scope: JournalScope,
        branch: &RecoveryBranchRecord,
        new_epoch: u32,
        new_floor_lsn: u64,
        new_peer: PeerId,
        new_checkpoint: &Checkpoint,
    ) -> Result<(), JournalError>;

    /// Load all recovery branches stored for `scope`.
    fn load_recovery_branches(
        &self,
        scope: JournalScope,
    ) -> Result<Vec<RecoveryBranchRecord>, JournalError>;

    /// Lock or purge protected cached data on access revocation per policy.
    fn revoke_document(
        &mut self,
        scope: JournalScope,
        purge_cached_data: bool,
    ) -> Result<(), JournalError>;
}
