//! Authoritative collaboration room WAL, idempotency receipts, database-clock leases,
//! outbox, and checkpoint CAS (`S05-02`).
//!
//! Every WAL row (`encrypted_intent`, `encrypted_raw`) and outbox event (`encrypted_event`)
//! is authenticated-encrypted under the workspace key (`RoomCipherKey`) scoped to
//! `D = (tenant_id, workspace_id, doc_id)`, `epoch`, `kind`, and `lsn`.
//!
//! Provides both an in-memory transactional store with chaos fault injection and a
//! production PostgreSQL 16 adapter (`PostgresRoomWalStore`, `#[cfg(not(target_arch = "wasm32"))]`)
//! backed by `0502_collab_log.sql`.

use crate::collab::admission::AuthSessionRef;
use crate::collab::checkpoint::{CheckpointCutKind, CheckpointRecord, CheckpointStatus, RoomScope};
use crate::collab::crypto::{
    open_collab_payload_with_dek, seal_collab_payload, CollabPayloadKind, RoomCipherKey,
};
use maktab_crypto::SecureRandom;
#[cfg(not(target_arch = "wasm32"))]
use maktab_protocol::collab::CollabError;
use maktab_protocol::collab::{Codec, Digest, PeerId, Stamp, WireErrorCode};
use maktab_protocol::{ActorId, KeyId, OperationId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Live room metadata row (`collab_rooms`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoomRow {
    pub scope: RoomScope,
    pub codec: Codec,
    pub schema: u16,
    pub epoch: u32,
    pub head_lsn: u64,
    pub floor_lsn: u64,
    pub checkpoint_id: Option<Uuid>,
    pub prev_checkpoint_id: Option<Uuid>,
    pub manifest_digest: Digest,
    pub acl_generation: u64,
    pub restore_generation: Uuid,
    pub policy_rev: u64,
    pub writer_fence: u64,
    pub lease_owner: Option<Uuid>,
    pub lease_until_ms: Option<u64>,
    /// True if the workspace or regional identity store is restore-fenced.
    pub restore_fenced: bool,
    /// True if the backing Drive item is Private Vault (disallowed for validated collab rooms).
    pub is_vault: bool,
    /// True if the backing Drive item or any ancestor folder is in Trash.
    pub trashed: bool,
}

/// Decrypted WAL change row (`collab_changes`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalChangeRow {
    pub lsn: u64,
    pub epoch: u32,
    pub op_id: OperationId,
    pub peer: PeerId,
    pub actor_id: ActorId,
    pub dek_id: KeyId,
    pub base_vector: Vec<u8>,
    pub base_frontier: Vec<u8>,
    pub intent_json: Vec<u8>,
    pub raw: Vec<u8>,
    pub raw_sha256: Digest,
    pub policy_rev: u64,
    pub committed_at_ms: u64,
}

/// Durable idempotency receipt (`collab_receipts`), retained across log pruning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptRow {
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub request_hash: Digest,
    pub epoch: u32,
    pub lsn: u64,
    pub ack_vector: Vec<u8>,
}

/// Decrypted domain outbox event (`collab_outbox`), replayed on actor restart after crash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboxRow {
    pub event_id: Uuid,
    pub lsn: u64,
    pub dek_id: KeyId,
    pub payload: Vec<u8>,
    pub dispatched_at_ms: Option<u64>,
}

/// Durable peer high-water mark (`collab_peer_hwm`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PeerHighWater {
    pub last_counter: u64,
    pub last_clock: u64,
}

/// Acquired database-clock lease handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcquiredLease {
    pub owner: Uuid,
    pub writer_fence: u64,
    pub lease_until_ms: u64,
    pub acl_generation: u64,
    pub restore_generation: Uuid,
}

/// Result of renewing an active database-clock lease, including live ACL/restore generations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenewedLease {
    pub lease_until_ms: u64,
    pub acl_generation: u64,
    pub restore_generation: Uuid,
}

/// Live actor membership & login-session authorization snapshot evaluated against the
/// authoritative database clock (`collab_actor_access_state`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorAccessState {
    pub allowed: bool,
    /// When `allowed == false`, distinguishes `WireErrorCode::SessionExpired` (idle/absolute
    /// timeout on an unrevoked session of an active member) from `WireErrorCode::Revoked`.
    pub deny_code: Option<WireErrorCode>,
    pub effective_expires_at_ms: Option<u64>,
    pub now_ms: u64,
}

/// Input to an atomic WAL commit under lock & lease fence.
#[derive(Clone, Debug)]
pub struct WalCommitInput {
    pub scope: RoomScope,
    pub lease_owner: Uuid,
    pub expected_fence: u64,
    pub expected_head_lsn: u64,
    pub expected_epoch: u32,
    pub expected_acl_generation: u64,
    pub expected_restore_generation: Uuid,
    pub expected_policy_rev: u64,
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub auth_session: AuthSessionRef,
    pub peer: PeerId,
    pub peer_counter: u64,
    pub peer_clock: u64,
    /// B1: `true` ONLY for verified Yrs deletion-only updates that add at least one new delete
    /// range without advancing the peer's state-vector clock (still requires `peer_counter > last_counter`).
    pub allows_equal_clock_delete: bool,
    pub base_vector: Vec<u8>,
    pub base_frontier: Vec<u8>,
    pub intent_json: Vec<u8>,
    pub raw: Vec<u8>,
    pub raw_sha256: Digest,
    pub request_hash: Digest,
    pub ack_vector: Vec<u8>,
    pub outbox_event_id: Uuid,
    pub outbox_payload: Vec<u8>,
}

/// Outcome of an atomic WAL commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WalCommitResult {
    pub lsn: u64,
    pub committed_at_ms: u64,
}

/// Compute the canonical SHA-256 request hash for receipt deduplication, covering
/// `D = (tenant_id, workspace_id, doc_id)`, `actor`, `peer`, `epoch`, `base`, `intent`, and
/// `raw_sha256`.
#[allow(clippy::too_many_arguments)]
pub fn canonical_request_hash(
    scope: RoomScope,
    actor_id: ActorId,
    peer: PeerId,
    epoch: u32,
    base: &Stamp,
    intent_json: &[u8],
    raw_sha256: Digest,
) -> Digest {
    let mut buf = Vec::with_capacity(
        20 + 16 * 4 + 8 + 4 + base.vector.len() + base.frontier.len() + intent_json.len() + 64,
    );
    buf.extend_from_slice(b"maktab.collab.req.v1");
    buf.extend_from_slice(scope.tenant_id.0.as_bytes());
    buf.extend_from_slice(scope.workspace_id.0.as_bytes());
    buf.extend_from_slice(scope.doc_id.0.as_bytes());
    buf.extend_from_slice(actor_id.0.as_bytes());
    buf.extend_from_slice(&peer.0.to_be_bytes());
    buf.extend_from_slice(&epoch.to_be_bytes());
    buf.extend_from_slice(base.codec.as_str().as_bytes());
    buf.extend_from_slice(&base.schema.to_be_bytes());
    buf.extend_from_slice(&(base.vector.len() as u64).to_be_bytes());
    buf.extend_from_slice(&base.vector);
    buf.extend_from_slice(&(base.frontier.len() as u64).to_be_bytes());
    buf.extend_from_slice(&base.frontier);
    buf.extend_from_slice(&(intent_json.len() as u64).to_be_bytes());
    buf.extend_from_slice(intent_json);
    buf.extend_from_slice(&raw_sha256.0);
    Digest(maktab_crypto::sha256(&buf))
}

/// Fault-injection hook for chaos testing crash boundaries in [`InMemoryRoomWalStore`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WalFault {
    FailBeforeCommit,
    FailAfterCommitBeforeAck,
    FailBeforeCas,
    /// Commits the checkpoint CAS durably, then returns `Err(Unavailable)` (uncertain outcome).
    CommitThenFailReturn,
    ExpireLeaseOnCommit,
    /// Simulates actor membership/session expiry between validation and atomic commit.
    ExpireActorBeforeCommit,
    /// Simulates a database read outage on the next `load_room` call.
    FailNextRead,
}

/// Input for [`RoomWalStore::cas_publish_full_checkpoint`], binding publication to the live
/// lease owner, fence, DB-clock expiry, and the last verified rollback checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FullCheckpointPublishInput {
    pub scope: RoomScope,
    pub lease_owner: Uuid,
    pub expected_epoch: u32,
    pub expected_fence: u64,
    pub prev_verified_checkpoint_id: Option<Uuid>,
    pub checkpoint_id: Uuid,
    pub new_floor_lsn: u64,
}

/// Storage boundary for collaboration room state, encrypted WAL, receipts, checkpoints,
/// outbox, and database-clock leases.
pub trait RoomWalStore: Send + Sync {
    /// Provision a new collaboration room row anchored to an initial verified genesis checkpoint.
    fn create_room(
        &self,
        room: RoomRow,
        genesis_checkpoint: CheckpointRecord,
    ) -> Result<(), WireErrorCode>;

    /// Load the current room row (including live ACL/restore-fence state).
    /// Fails closed with `Denied` if the backing Drive item was permanently deleted.
    fn load_room(&self, scope: RoomScope) -> Result<Option<RoomRow>, WireErrorCode>;

    /// Evaluate one actor's live workspace membership and required backing login session
    /// against the authoritative database clock.
    fn check_actor_access(
        &self,
        scope: RoomScope,
        actor_id: ActorId,
        auth_session: AuthSessionRef,
    ) -> Result<ActorAccessState, WireErrorCode>;

    /// Batched evaluation of all connected subscribers in ONE query/transaction (`A4`).
    fn check_actors_access_batch(
        &self,
        scope: RoomScope,
        checks: &[(ActorId, AuthSessionRef)],
    ) -> Result<Vec<ActorAccessState>, WireErrorCode>;

    /// Renew `web_sessions.idle_until` (never past `absolute_until`, never for revoked or
    /// already-expired sessions) on real user socket activity (`A1`). Returns the updated
    /// `idle_until` in Unix milliseconds if extended.
    fn touch_web_session(
        &self,
        scope: RoomScope,
        actor_id: ActorId,
        session_id: Uuid,
    ) -> Result<Option<u64>, WireErrorCode>;

    /// Acquire a database-clock writer lease (`ttl_ms`, default 15,000 ms), advancing `writer_fence`.
    fn acquire_lease(
        &self,
        scope: RoomScope,
        owner: Uuid,
        ttl_ms: u64,
    ) -> Result<AcquiredLease, WireErrorCode>;

    /// Renew an active database-clock lease for `(owner, writer_fence)`, returning the new
    /// database-clock expiry along with live workspace ACL and restore generations.
    fn renew_lease(
        &self,
        scope: RoomScope,
        owner: Uuid,
        writer_fence: u64,
        ttl_ms: u64,
    ) -> Result<RenewedLease, WireErrorCode>;

    /// Lookup an idempotency receipt by `(D, op_id)`.
    fn lookup_receipt(
        &self,
        scope: RoomScope,
        op_id: OperationId,
    ) -> Result<Option<ReceiptRow>, WireErrorCode>;

    /// Load durable peer high-water mark for `(D, peer)`.
    fn load_peer_hwm(&self, scope: RoomScope, peer: PeerId)
        -> Result<PeerHighWater, WireErrorCode>;

    /// Atomically validate lease/fence/head/epoch/ACL/restore-fence and commit
    /// `collab_changes` + `collab_receipts` + `collab_peer_hwm` + `collab_outbox` + `rooms.head_lsn`.
    fn commit_change_atomic(
        &self,
        input: WalCommitInput,
        cipher_key: &RoomCipherKey,
        rng: &dyn SecureRandom,
    ) -> Result<WalCommitResult, WireErrorCode>;

    /// Read committed WAL rows strictly after `after_lsn` up to `up_to_lsn` (inclusive),
    /// ordered by ascending `lsn`.
    fn read_tail(
        &self,
        scope: RoomScope,
        after_lsn: u64,
        up_to_lsn: Option<u64>,
        cipher_key: &RoomCipherKey,
    ) -> Result<Vec<WalChangeRow>, WireErrorCode>;

    /// Read undispatched outbox events for crash recovery replay.
    fn read_undispatched_outbox(
        &self,
        scope: RoomScope,
        cipher_key: &RoomCipherKey,
    ) -> Result<Vec<OutboxRow>, WireErrorCode>;

    /// Mark an outbox event as dispatched.
    fn mark_outbox_dispatched(&self, scope: RoomScope, event_id: Uuid)
        -> Result<(), WireErrorCode>;

    /// Stage a newly verified checkpoint row before CAS publication.
    fn stage_checkpoint(
        &self,
        scope: RoomScope,
        record: CheckpointRecord,
    ) -> Result<(), WireErrorCode>;

    /// Load a checkpoint metadata row by ID.
    fn load_checkpoint(
        &self,
        scope: RoomScope,
        checkpoint_id: Uuid,
    ) -> Result<Option<CheckpointRecord>, WireErrorCode>;

    /// Compare-and-swap the room's active full checkpoint pointer and floor for the captured
    /// `(lease_owner, epoch, writer_fence)` while the lease is still unexpired against the
    /// database clock, preserving rows above `at_lsn` and keeping the last verified checkpoint
    /// (`prev_verified_checkpoint_id`) for rollback. Never increments `epoch`.
    fn cas_publish_full_checkpoint(
        &self,
        input: FullCheckpointPublishInput,
    ) -> Result<(), WireErrorCode>;

    /// Guarded pruning of hot `collab_changes` rows `<= up_to_lsn` (`<= floor_lsn`).
    /// Receipts are NEVER pruned by this call.
    fn prune_covered_changes(
        &self,
        scope: RoomScope,
        expected_fence: u64,
        up_to_lsn: u64,
    ) -> Result<u64, WireErrorCode>;

    /// Atomically publish a verified shallow compaction epoch transition: requires live lease,
    /// exact `expected_epoch`, `expected_fence`, and exact `expected_head_lsn`, marks
    /// `archived_checkpoint_id` archived and `shallow_checkpoint_id` verified, advances `epoch`
    /// (`expected_epoch + 1`) and `writer_fence`, and sets `floor_lsn = expected_head_lsn`.
    #[allow(clippy::too_many_arguments)]
    fn cas_publish_shallow_epoch(
        &self,
        scope: RoomScope,
        lease_owner: Uuid,
        expected_epoch: u32,
        expected_fence: u64,
        expected_head_lsn: u64,
        archived_checkpoint_id: Uuid,
        shallow_checkpoint_id: Uuid,
    ) -> Result<(u32, u64), WireErrorCode>;

    /// Count hot WAL rows currently retained for `scope`.
    fn hot_tail_stats(&self, scope: RoomScope) -> Result<(u64, u64), WireErrorCode>;
}

// ---------------------------------------------------------------------------
// In-memory transactional WAL store with DB-clock simulation & fault injection
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct StoredWalEntry {
    lsn: u64,
    epoch: u32,
    op_id: OperationId,
    peer: PeerId,
    actor_id: ActorId,
    dek_id: KeyId,
    base_vector: Vec<u8>,
    base_frontier: Vec<u8>,
    encrypted_intent: Vec<u8>,
    encrypted_raw: Vec<u8>,
    raw_sha256: Digest,
    policy_rev: u64,
    committed_at_ms: u64,
}

#[derive(Clone, Debug)]
struct StoredOutboxEntry {
    event_id: Uuid,
    lsn: u64,
    epoch: u32,
    dek_id: KeyId,
    encrypted_event: Vec<u8>,
    dispatched_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct InMemoryMemberAccess {
    active: bool,
    expires_at_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct InMemoryRoomState {
    row: RoomRow,
    deleted: bool,
    changes: BTreeMap<u64, StoredWalEntry>,
    receipts: BTreeMap<Uuid, ReceiptRow>,
    checkpoints: BTreeMap<Uuid, CheckpointRecord>,
    outbox: BTreeMap<Uuid, StoredOutboxEntry>,
    peer_hwm: BTreeMap<u64, PeerHighWater>,
}

#[derive(Clone, Copy, Debug, Default)]
struct InMemoryAuthSession {
    revoked: bool,
    idle_until_ms: Option<u64>,
    absolute_until_ms: Option<u64>,
}

#[derive(Default)]
struct InMemoryWalInner {
    now_ms: u64,
    identity_fenced: bool,
    rooms: BTreeMap<(Uuid, Uuid, Uuid), InMemoryRoomState>,
    members: BTreeMap<(Uuid, Uuid, Uuid), InMemoryMemberAccess>,
    auth_sessions: BTreeMap<AuthSessionRef, InMemoryAuthSession>,
    fault: Option<WalFault>,
    load_room_calls: u64,
    actor_check_calls: u64,
    touch_session_calls: u64,
}

/// Thread-safe in-memory [`RoomWalStore`] mirroring `0502_collab_log.sql` semantics,
/// storing ONLY encrypted WAL/outbox ciphertexts (never plaintext document bytes).
#[derive(Clone, Default)]
pub struct InMemoryRoomWalStore {
    inner: Arc<Mutex<InMemoryWalInner>>,
}

impl InMemoryRoomWalStore {
    pub fn new(initial_clock_ms: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(InMemoryWalInner {
                now_ms: initial_clock_ms,
                identity_fenced: false,
                rooms: BTreeMap::new(),
                members: BTreeMap::new(),
                auth_sessions: BTreeMap::new(),
                fault: None,
                load_room_calls: 0,
                actor_check_calls: 0,
                touch_session_calls: 0,
            })),
        }
    }

    pub fn reset_call_counts(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.load_room_calls = 0;
        g.actor_check_calls = 0;
        g.touch_session_calls = 0;
    }

    pub fn call_counts(&self) -> (u64, u64) {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (g.load_room_calls, g.actor_check_calls)
    }

    pub fn touch_session_calls(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .touch_session_calls
    }

    /// Configure a workspace member's live active/expiry state (`workspace_members`).
    pub fn set_member_access(
        &self,
        scope: RoomScope,
        actor_id: ActorId,
        active: bool,
        expires_at_ms: Option<u64>,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.members.insert(
            (scope.tenant_id.0, scope.workspace_id.0, actor_id.0),
            InMemoryMemberAccess {
                active,
                expires_at_ms,
            },
        );
    }

    /// Configure an expiry deadline for a backing login session (`web_sessions` / `grant_families`).
    pub fn set_auth_session_deadline(&self, auth: AuthSessionRef, expires_at_ms: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = g.auth_sessions.entry(auth).or_default();
        entry.idle_until_ms = Some(expires_at_ms);
    }

    /// Configure both `idle_until_ms` and `absolute_until_ms` on an in-memory web session (`A1`).
    pub fn set_web_session_windows(
        &self,
        session_id: Uuid,
        idle_until_ms: u64,
        absolute_until_ms: u64,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = g
            .auth_sessions
            .entry(AuthSessionRef::WebSession(session_id))
            .or_default();
        entry.idle_until_ms = Some(idle_until_ms);
        entry.absolute_until_ms = Some(absolute_until_ms);
    }

    /// Revoke a backing login session (logout or native device/grant-family revocation).
    pub fn revoke_auth_session(&self, auth: AuthSessionRef) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.auth_sessions.entry(auth).or_default().revoked = true;
    }

    /// Simulate permanent deletion of the backing `drive_items` row (purge sweeper).
    pub fn delete_item(&self, scope: RoomScope) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            st.deleted = true;
        }
    }

    pub fn advance_clock_ms(&self, delta_ms: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.now_ms = g.now_ms.saturating_add(delta_ms);
    }

    pub fn now_ms(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).now_ms
    }

    pub fn set_fault(&self, fault: Option<WalFault>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).fault = fault;
    }

    /// Simulate a workspace ACL epoch change (e.g., permission revoked / lowered).
    pub fn bump_acl_generation(&self, scope: RoomScope, new_acl_generation: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            st.row.acl_generation = new_acl_generation;
        }
    }

    /// Simulate a workspace restore fence (`reconcile_pending`) or reconcile lift (`restore_generation`).
    pub fn set_workspace_restore_state(
        &self,
        scope: RoomScope,
        reconcile_pending: bool,
        restore_generation: Uuid,
    ) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            st.row.restore_fenced = reconcile_pending;
            st.row.restore_generation = restore_generation;
        }
    }

    /// Simulate a regional identity restore fence (`auth_restore_pending()`).
    pub fn set_identity_restore_fenced(&self, fenced: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.identity_fenced = fenced;
    }

    /// Simulate trashing or restoring the document (or an ancestor folder).
    pub fn set_trashed(&self, scope: RoomScope, trashed: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            st.row.trashed = trashed;
        }
    }

    /// Test helper: override the recorded epoch of a stored WAL row to test recovery rejection.
    pub fn tamper_wal_row_epoch(&self, scope: RoomScope, lsn: u64, new_epoch: u32) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            if let Some(ch) = st.changes.get_mut(&lsn) {
                ch.epoch = new_epoch;
            }
        }
    }

    /// Simulate a policy revision change (e.g., sheet range lock or signature guard update).
    pub fn set_policy_rev(&self, scope: RoomScope, policy_rev: u64) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(st) =
            g.rooms
                .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            st.row.policy_rev = policy_rev;
        }
    }

    /// Inspect raw stored encrypted WAL bytes to prove no plaintext leaks into storage.
    pub fn raw_encrypted_wal_bytes(&self, scope: RoomScope) -> Vec<u8> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        if let Some(st) = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        {
            for ch in st.changes.values() {
                out.extend_from_slice(&ch.encrypted_intent);
                out.extend_from_slice(&ch.encrypted_raw);
            }
            for ev in st.outbox.values() {
                out.extend_from_slice(&ev.encrypted_event);
            }
        }
        out
    }

    pub fn receipt_count(&self, scope: RoomScope) -> usize {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .map_or(0, |st| st.receipts.len())
    }
}

impl RoomWalStore for InMemoryRoomWalStore {
    fn create_room(
        &self,
        mut room: RoomRow,
        mut genesis_checkpoint: CheckpointRecord,
    ) -> Result<(), WireErrorCode> {
        if room.is_vault || room.trashed {
            return Err(WireErrorCode::Denied);
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.identity_fenced || room.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        let key = (
            room.scope.tenant_id.0,
            room.scope.workspace_id.0,
            room.scope.doc_id.0,
        );
        if g.rooms.contains_key(&key) {
            return Err(WireErrorCode::DuplicateConflict);
        }
        genesis_checkpoint.status = CheckpointStatus::Verified;
        room.checkpoint_id = Some(genesis_checkpoint.checkpoint_id);
        let mut checkpoints = BTreeMap::new();
        checkpoints.insert(genesis_checkpoint.checkpoint_id, genesis_checkpoint);
        g.rooms.insert(
            key,
            InMemoryRoomState {
                row: room,
                deleted: false,
                changes: BTreeMap::new(),
                receipts: BTreeMap::new(),
                checkpoints,
                outbox: BTreeMap::new(),
                peer_hwm: BTreeMap::new(),
            },
        );
        Ok(())
    }

    fn load_room(&self, scope: RoomScope) -> Result<Option<RoomRow>, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.load_room_calls = g.load_room_calls.saturating_add(1);
        if matches!(g.fault, Some(WalFault::FailNextRead)) {
            g.fault = None;
            return Err(WireErrorCode::Unavailable);
        }
        let Some(st) = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        else {
            return Ok(None);
        };
        if st.row.scope.region != scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        if st.deleted {
            return Err(WireErrorCode::Denied);
        }
        let mut row = st.row.clone();
        row.restore_fenced |= g.identity_fenced;
        Ok(Some(row))
    }

    fn check_actor_access(
        &self,
        scope: RoomScope,
        actor_id: ActorId,
        auth_session: AuthSessionRef,
    ) -> Result<ActorAccessState, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.actor_check_calls = g.actor_check_calls.saturating_add(1);
        if matches!(g.fault, Some(WalFault::FailNextRead)) {
            g.fault = None;
            return Err(WireErrorCode::Unavailable);
        }
        if g.rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .is_some_and(|st| st.deleted)
        {
            return Err(WireErrorCode::Denied);
        }
        Ok(eval_in_memory_actor_access(
            &g,
            scope,
            actor_id,
            auth_session,
        ))
    }

    fn check_actors_access_batch(
        &self,
        scope: RoomScope,
        checks: &[(ActorId, AuthSessionRef)],
    ) -> Result<Vec<ActorAccessState>, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.actor_check_calls = g.actor_check_calls.saturating_add(1);
        if matches!(g.fault, Some(WalFault::FailNextRead)) {
            g.fault = None;
            return Err(WireErrorCode::Unavailable);
        }
        if g.rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .is_some_and(|st| st.deleted)
        {
            return Err(WireErrorCode::Denied);
        }
        Ok(checks
            .iter()
            .map(|&(actor_id, auth_session)| {
                eval_in_memory_actor_access(&g, scope, actor_id, auth_session)
            })
            .collect())
    }

    fn touch_web_session(
        &self,
        _scope: RoomScope,
        _actor_id: ActorId,
        session_id: Uuid,
    ) -> Result<Option<u64>, WireErrorCode> {
        const SESSION_IDLE_MS: u64 = 1_800_000;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.touch_session_calls = g.touch_session_calls.saturating_add(1);
        let now = g.now_ms;
        let auth = AuthSessionRef::WebSession(session_id);
        let Some(sess) = g.auth_sessions.get_mut(&auth) else {
            return Ok(None);
        };
        if sess.revoked {
            return Ok(None);
        }
        if sess.idle_until_ms.is_some_and(|u| u <= now)
            || sess.absolute_until_ms.is_some_and(|a| a <= now)
        {
            return Ok(None);
        }
        let target = now.saturating_add(SESSION_IDLE_MS);
        let capped = match sess.absolute_until_ms {
            Some(abs) => target.min(abs),
            None => target,
        };
        if sess.idle_until_ms.is_none_or(|cur| capped > cur) {
            sess.idle_until_ms = Some(capped);
            Ok(Some(capped))
        } else {
            Ok(sess.idle_until_ms)
        }
    }

    fn acquire_lease(
        &self,
        scope: RoomScope,
        owner: Uuid,
        ttl_ms: u64,
    ) -> Result<AcquiredLease, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.identity_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        let now = g.now_ms;
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.scope.region != scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        if st.row.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if st.row.is_vault || st.row.trashed {
            return Err(WireErrorCode::Denied);
        }
        if let (Some(cur_owner), Some(until)) = (st.row.lease_owner, st.row.lease_until_ms) {
            if cur_owner != owner && until > now {
                return Err(WireErrorCode::LeaseLost);
            }
        }
        st.row.writer_fence = st.row.writer_fence.saturating_add(1);
        let until = now.saturating_add(ttl_ms);
        st.row.lease_owner = Some(owner);
        st.row.lease_until_ms = Some(until);
        Ok(AcquiredLease {
            owner,
            writer_fence: st.row.writer_fence,
            lease_until_ms: until,
            acl_generation: st.row.acl_generation,
            restore_generation: st.row.restore_generation,
        })
    }

    fn renew_lease(
        &self,
        scope: RoomScope,
        owner: Uuid,
        writer_fence: u64,
        ttl_ms: u64,
    ) -> Result<RenewedLease, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.identity_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        let now = g.now_ms;
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.scope.region != scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        if st.row.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if st.row.is_vault || st.row.trashed {
            return Err(WireErrorCode::Denied);
        }
        if st.row.lease_owner != Some(owner)
            || st.row.writer_fence != writer_fence
            || st.row.lease_until_ms.is_none_or(|until| until <= now)
        {
            return Err(WireErrorCode::LeaseLost);
        }
        let new_until = now.saturating_add(ttl_ms);
        st.row.lease_until_ms = Some(new_until);
        Ok(RenewedLease {
            lease_until_ms: new_until,
            acl_generation: st.row.acl_generation,
            restore_generation: st.row.restore_generation,
        })
    }

    fn lookup_receipt(
        &self,
        scope: RoomScope,
        op_id: OperationId,
    ) -> Result<Option<ReceiptRow>, WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        else {
            return Ok(None);
        };
        if st.row.scope.region != scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        Ok(st.receipts.get(&op_id.0).cloned())
    }

    fn load_peer_hwm(
        &self,
        scope: RoomScope,
        peer: PeerId,
    ) -> Result<PeerHighWater, WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        else {
            return Ok(PeerHighWater::default());
        };
        Ok(st.peer_hwm.get(&peer.0).copied().unwrap_or_default())
    }

    fn commit_change_atomic(
        &self,
        input: WalCommitInput,
        cipher_key: &RoomCipherKey,
        rng: &dyn SecureRandom,
    ) -> Result<WalCommitResult, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.identity_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        let fault = g.fault.take();
        if matches!(fault, Some(WalFault::FailBeforeCommit)) {
            return Err(WireErrorCode::Unavailable);
        }
        if matches!(fault, Some(WalFault::ExpireLeaseOnCommit)) {
            return Err(WireErrorCode::LeaseLost);
        }
        if matches!(fault, Some(WalFault::ExpireActorBeforeCommit)) {
            return Err(WireErrorCode::Revoked);
        }
        let now = g.now_ms;
        // Recheck live workspace membership and login session against the store clock
        // inside the commit critical section before writing any WAL/receipt/outbox row.
        let actor_st =
            eval_in_memory_actor_access(&g, input.scope, input.actor_id, input.auth_session);
        if !actor_st.allowed {
            return Err(actor_st.deny_code.unwrap_or(WireErrorCode::Revoked));
        }
        let st = g
            .rooms
            .get_mut(&(
                input.scope.tenant_id.0,
                input.scope.workspace_id.0,
                input.scope.doc_id.0,
            ))
            .ok_or(WireErrorCode::Denied)?;

        if st.row.scope.region != input.scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        if st.deleted {
            return Err(WireErrorCode::Denied);
        }
        if st.row.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if st.row.is_vault || st.row.trashed {
            return Err(WireErrorCode::Denied);
        }
        // Recheck lease owner, expiry, fence.
        if st.row.lease_owner != Some(input.lease_owner)
            || st.row.writer_fence != input.expected_fence
            || st.row.lease_until_ms.is_none_or(|until| until <= now)
        {
            return Err(WireErrorCode::LeaseLost);
        }
        // Recheck epoch, head_lsn, ACL generation, restore generation, policy revision.
        if st.row.epoch != input.expected_epoch {
            return Err(WireErrorCode::StaleEpoch);
        }
        if st.row.acl_generation != input.expected_acl_generation
            || st.row.restore_generation != input.expected_restore_generation
        {
            return Err(WireErrorCode::Revoked);
        }
        if st.row.policy_rev != input.expected_policy_rev {
            return Err(WireErrorCode::Protected);
        }
        if st.row.head_lsn != input.expected_head_lsn {
            return Err(WireErrorCode::NeedBase);
        }
        if st.receipts.contains_key(&input.op_id.0) {
            return Err(WireErrorCode::DuplicateConflict);
        }

        // Prevent re-appending a trimmed or overlapping operation under a fresh ID using
        // durable peer HWM (strictly advancing peer counter AND engine clock, with the B1
        // exception for verified Yrs deletion-only updates that add new delete ranges).
        let hwm = st.peer_hwm.get(&input.peer.0).copied().unwrap_or_default();
        if input.peer_counter > 0 && input.peer_counter <= hwm.last_counter {
            return Err(WireErrorCode::DuplicateConflict);
        }
        if input.allows_equal_clock_delete {
            if input.peer_counter == 0 || input.peer_clock < hwm.last_clock {
                return Err(WireErrorCode::DuplicateConflict);
            }
        } else if input.peer_clock == 0 || input.peer_clock <= hwm.last_clock {
            return Err(WireErrorCode::DuplicateConflict);
        }

        let new_lsn = st
            .row
            .head_lsn
            .checked_add(1)
            .ok_or(WireErrorCode::BudgetExceeded)?;

        // Encrypt intent, raw batch, and outbox event before committing atomically.
        let encrypted_intent = seal_collab_payload(
            cipher_key,
            rng,
            input.scope.tenant_id,
            input.scope.workspace_id,
            input.scope.doc_id,
            input.expected_epoch,
            new_lsn,
            CollabPayloadKind::WalIntent,
            &input.intent_json,
        )
        .map_err(|_| WireErrorCode::Unavailable)?;
        let encrypted_raw = seal_collab_payload(
            cipher_key,
            rng,
            input.scope.tenant_id,
            input.scope.workspace_id,
            input.scope.doc_id,
            input.expected_epoch,
            new_lsn,
            CollabPayloadKind::WalRaw,
            &input.raw,
        )
        .map_err(|_| WireErrorCode::Unavailable)?;
        let encrypted_event = seal_collab_payload(
            cipher_key,
            rng,
            input.scope.tenant_id,
            input.scope.workspace_id,
            input.scope.doc_id,
            input.expected_epoch,
            new_lsn,
            CollabPayloadKind::OutboxEvent,
            &input.outbox_payload,
        )
        .map_err(|_| WireErrorCode::Unavailable)?;

        // Atomic commit: WAL row, receipt, peer HWM, outbox, and head_lsn together.
        let active_dek = cipher_key.dek_id;
        st.changes.insert(
            new_lsn,
            StoredWalEntry {
                lsn: new_lsn,
                epoch: input.expected_epoch,
                op_id: input.op_id,
                peer: input.peer,
                actor_id: input.actor_id,
                dek_id: active_dek,
                base_vector: input.base_vector,
                base_frontier: input.base_frontier,
                encrypted_intent,
                encrypted_raw,
                raw_sha256: input.raw_sha256,
                policy_rev: input.expected_policy_rev,
                committed_at_ms: now,
            },
        );
        st.receipts.insert(
            input.op_id.0,
            ReceiptRow {
                op_id: input.op_id,
                actor_id: input.actor_id,
                request_hash: input.request_hash,
                epoch: input.expected_epoch,
                lsn: new_lsn,
                ack_vector: input.ack_vector,
            },
        );
        st.peer_hwm.insert(
            input.peer.0,
            PeerHighWater {
                last_counter: hwm.last_counter.max(input.peer_counter),
                last_clock: hwm.last_clock.max(input.peer_clock),
            },
        );
        st.outbox.insert(
            input.outbox_event_id,
            StoredOutboxEntry {
                event_id: input.outbox_event_id,
                lsn: new_lsn,
                epoch: input.expected_epoch,
                dek_id: active_dek,
                encrypted_event,
                dispatched_at_ms: None,
            },
        );
        st.row.head_lsn = new_lsn;

        // Chaos fault: committed durably, but simulated crash before ACK returns to caller.
        if matches!(fault, Some(WalFault::FailAfterCommitBeforeAck)) {
            return Err(WireErrorCode::Unavailable);
        }

        Ok(WalCommitResult {
            lsn: new_lsn,
            committed_at_ms: now,
        })
    }

    fn read_tail(
        &self,
        scope: RoomScope,
        after_lsn: u64,
        up_to_lsn: Option<u64>,
        cipher_key: &RoomCipherKey,
    ) -> Result<Vec<WalChangeRow>, WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let st = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.scope.region != scope.region {
            return Err(WireErrorCode::RegionMismatch);
        }
        let bound = up_to_lsn.unwrap_or(u64::MAX);
        if after_lsn >= bound {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for (&lsn, ch) in st.changes.range((after_lsn.saturating_add(1))..=bound) {
            if ch.lsn != lsn {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
            let intent_json = open_collab_payload_with_dek(
                cipher_key,
                ch.dek_id,
                scope.tenant_id,
                scope.workspace_id,
                scope.doc_id,
                ch.epoch,
                lsn,
                CollabPayloadKind::WalIntent,
                &ch.encrypted_intent,
            )
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
            let raw = open_collab_payload_with_dek(
                cipher_key,
                ch.dek_id,
                scope.tenant_id,
                scope.workspace_id,
                scope.doc_id,
                ch.epoch,
                lsn,
                CollabPayloadKind::WalRaw,
                &ch.encrypted_raw,
            )
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
            out.push(WalChangeRow {
                lsn,
                epoch: ch.epoch,
                op_id: ch.op_id,
                peer: ch.peer,
                actor_id: ch.actor_id,
                dek_id: ch.dek_id,
                base_vector: ch.base_vector.clone(),
                base_frontier: ch.base_frontier.clone(),
                intent_json,
                raw,
                raw_sha256: ch.raw_sha256,
                policy_rev: ch.policy_rev,
                committed_at_ms: ch.committed_at_ms,
            });
        }
        Ok(out)
    }

    fn read_undispatched_outbox(
        &self,
        scope: RoomScope,
        cipher_key: &RoomCipherKey,
    ) -> Result<Vec<OutboxRow>, WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let st = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        let mut items: Vec<&StoredOutboxEntry> = st
            .outbox
            .values()
            .filter(|e| e.dispatched_at_ms.is_none())
            .collect();
        items.sort_by_key(|e| (e.lsn, e.event_id));
        let mut out = Vec::with_capacity(items.len());
        for ev in items {
            let payload = open_collab_payload_with_dek(
                cipher_key,
                ev.dek_id,
                scope.tenant_id,
                scope.workspace_id,
                scope.doc_id,
                ev.epoch,
                ev.lsn,
                CollabPayloadKind::OutboxEvent,
                &ev.encrypted_event,
            )
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
            out.push(OutboxRow {
                event_id: ev.event_id,
                lsn: ev.lsn,
                dek_id: ev.dek_id,
                payload,
                dispatched_at_ms: ev.dispatched_at_ms,
            });
        }
        Ok(out)
    }

    fn mark_outbox_dispatched(
        &self,
        scope: RoomScope,
        event_id: Uuid,
    ) -> Result<(), WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = g.now_ms;
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if let Some(ev) = st.outbox.get_mut(&event_id) {
            ev.dispatched_at_ms = Some(now);
        }
        Ok(())
    }

    fn stage_checkpoint(
        &self,
        scope: RoomScope,
        record: CheckpointRecord,
    ) -> Result<(), WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        st.checkpoints.insert(record.checkpoint_id, record);
        Ok(())
    }

    fn load_checkpoint(
        &self,
        scope: RoomScope,
        checkpoint_id: Uuid,
    ) -> Result<Option<CheckpointRecord>, WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
        else {
            return Ok(None);
        };
        Ok(st.checkpoints.get(&checkpoint_id).cloned())
    }

    fn cas_publish_full_checkpoint(
        &self,
        input: FullCheckpointPublishInput,
    ) -> Result<(), WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let fault = g.fault.take();
        if matches!(fault, Some(WalFault::FailBeforeCas)) {
            return Err(WireErrorCode::LeaseLost);
        }
        let now = g.now_ms;
        let st = g
            .rooms
            .get_mut(&(
                input.scope.tenant_id.0,
                input.scope.workspace_id.0,
                input.scope.doc_id.0,
            ))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.lease_owner != Some(input.lease_owner)
            || st.row.lease_until_ms.is_none_or(|until| until <= now)
            || st.row.epoch != input.expected_epoch
            || st.row.writer_fence != input.expected_fence
        {
            return Err(WireErrorCode::LeaseLost);
        }
        if input.new_floor_lsn > st.row.head_lsn || input.new_floor_lsn < st.row.floor_lsn {
            return Err(WireErrorCode::InvalidFrame);
        }
        if let Some(prev_id) = input.prev_verified_checkpoint_id {
            let prev_ok = st.checkpoints.get(&prev_id).is_some_and(|c| {
                matches!(
                    c.status,
                    CheckpointStatus::Verified | CheckpointStatus::Archived
                )
            });
            if !prev_ok {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
        }
        let cp = st
            .checkpoints
            .get_mut(&input.checkpoint_id)
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        if cp.epoch != input.expected_epoch || cp.cut_kind != CheckpointCutKind::Full {
            return Err(WireErrorCode::CorruptCheckpoint);
        }
        cp.status = CheckpointStatus::Verified;
        st.row.prev_checkpoint_id = input.prev_verified_checkpoint_id.or(st.row.checkpoint_id);
        st.row.checkpoint_id = Some(input.checkpoint_id);
        st.row.floor_lsn = input.new_floor_lsn;
        if matches!(fault, Some(WalFault::CommitThenFailReturn)) {
            return Err(WireErrorCode::Unavailable);
        }
        Ok(())
    }

    fn prune_covered_changes(
        &self,
        scope: RoomScope,
        expected_fence: u64,
        up_to_lsn: u64,
    ) -> Result<u64, WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.writer_fence != expected_fence {
            return Err(WireErrorCode::LeaseLost);
        }
        if up_to_lsn > st.row.floor_lsn {
            return Err(WireErrorCode::DuplicateConflict);
        }
        let active_id = st
            .row
            .checkpoint_id
            .ok_or(WireErrorCode::DuplicateConflict)?;
        let active = st
            .checkpoints
            .get(&active_id)
            .ok_or(WireErrorCode::DuplicateConflict)?;
        if active.status != CheckpointStatus::Verified || active.at_lsn < up_to_lsn {
            return Err(WireErrorCode::DuplicateConflict);
        }
        let active_kind = active.cut_kind;
        let active_epoch = active.epoch;

        let before = st.changes.len();
        if active_kind == CheckpointCutKind::Full {
            let prev_id = st
                .row
                .prev_checkpoint_id
                .ok_or(WireErrorCode::DuplicateConflict)?;
            let prev = st
                .checkpoints
                .get(&prev_id)
                .ok_or(WireErrorCode::DuplicateConflict)?;
            if !matches!(
                prev.status,
                CheckpointStatus::Verified | CheckpointStatus::Archived
            ) || up_to_lsn > prev.at_lsn
            {
                return Err(WireErrorCode::DuplicateConflict);
            }
            st.changes.retain(|&lsn, _| lsn > up_to_lsn);
        } else {
            let has_archived_prior = st.checkpoints.values().any(|c| {
                c.cut_kind == CheckpointCutKind::Full
                    && c.status == CheckpointStatus::Archived
                    && c.epoch < active_epoch
                    && c.at_lsn >= up_to_lsn
            });
            if !has_archived_prior {
                return Err(WireErrorCode::DuplicateConflict);
            }
            st.changes
                .retain(|&lsn, ch| !(lsn <= up_to_lsn && ch.epoch < active_epoch));
        }
        Ok((before - st.changes.len()) as u64)
    }

    fn cas_publish_shallow_epoch(
        &self,
        scope: RoomScope,
        lease_owner: Uuid,
        expected_epoch: u32,
        expected_fence: u64,
        expected_head_lsn: u64,
        archived_checkpoint_id: Uuid,
        shallow_checkpoint_id: Uuid,
    ) -> Result<(u32, u64), WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let fault = g.fault.take();
        if matches!(fault, Some(WalFault::FailBeforeCas)) {
            return Err(WireErrorCode::LeaseLost);
        }
        if g.identity_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        let now = g.now_ms;
        let st = g
            .rooms
            .get_mut(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        if st.row.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if st.row.is_vault || st.row.trashed {
            return Err(WireErrorCode::Denied);
        }
        if st.row.lease_owner != Some(lease_owner)
            || st.row.writer_fence != expected_fence
            || st.row.lease_until_ms.is_none_or(|until| until <= now)
            || st.row.epoch != expected_epoch
            || st.row.head_lsn != expected_head_lsn
        {
            return Err(WireErrorCode::LeaseLost);
        }
        let new_epoch = expected_epoch
            .checked_add(1)
            .ok_or(WireErrorCode::BudgetExceeded)?;
        let new_fence = st
            .row
            .writer_fence
            .checked_add(1)
            .ok_or(WireErrorCode::BudgetExceeded)?;

        {
            let arch = st
                .checkpoints
                .get_mut(&archived_checkpoint_id)
                .ok_or(WireErrorCode::CorruptCheckpoint)?;
            if arch.epoch != expected_epoch
                || arch.cut_kind != CheckpointCutKind::Full
                || arch.at_lsn != expected_head_lsn
            {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
            arch.status = CheckpointStatus::Archived;
        }
        {
            let cp = st
                .checkpoints
                .get_mut(&shallow_checkpoint_id)
                .ok_or(WireErrorCode::CorruptCheckpoint)?;
            if cp.epoch != new_epoch
                || cp.cut_kind != CheckpointCutKind::Shallow
                || cp.at_lsn != expected_head_lsn
            {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
            cp.status = CheckpointStatus::Verified;
        }
        st.row.prev_checkpoint_id = Some(archived_checkpoint_id);
        st.row.epoch = new_epoch;
        st.row.writer_fence = new_fence;
        st.row.checkpoint_id = Some(shallow_checkpoint_id);
        st.row.floor_lsn = expected_head_lsn;
        if matches!(fault, Some(WalFault::CommitThenFailReturn)) {
            return Err(WireErrorCode::Unavailable);
        }
        Ok((new_epoch, new_fence))
    }

    fn hot_tail_stats(&self, scope: RoomScope) -> Result<(u64, u64), WireErrorCode> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let st = g
            .rooms
            .get(&(scope.tenant_id.0, scope.workspace_id.0, scope.doc_id.0))
            .ok_or(WireErrorCode::Denied)?;
        let count = st.changes.len() as u64;
        let bytes: u64 = st
            .changes
            .values()
            .map(|c| (c.encrypted_raw.len() + c.encrypted_intent.len()) as u64)
            .sum();
        Ok((count, bytes))
    }
}

// ---------------------------------------------------------------------------
// Production PostgreSQL 16 WAL store (`0502_collab_log.sql`)
// ---------------------------------------------------------------------------

fn eval_in_memory_actor_access(
    g: &InMemoryWalInner,
    scope: RoomScope,
    actor_id: ActorId,
    auth_session: AuthSessionRef,
) -> ActorAccessState {
    let now = g.now_ms;
    let mut eff_exp: Option<u64> = None;
    if let Some(m) = g
        .members
        .get(&(scope.tenant_id.0, scope.workspace_id.0, actor_id.0))
    {
        if !m.active || m.expires_at_ms.is_some_and(|exp| now >= exp) {
            return ActorAccessState {
                allowed: false,
                deny_code: Some(WireErrorCode::Revoked),
                effective_expires_at_ms: m.expires_at_ms,
                now_ms: now,
            };
        }
        eff_exp = m.expires_at_ms;
    }

    if let Some((_, auth_id)) = auth_session.kind_and_id() {
        if auth_id.is_nil() {
            return ActorAccessState {
                allowed: false,
                deny_code: Some(WireErrorCode::Revoked),
                effective_expires_at_ms: eff_exp,
                now_ms: now,
            };
        }
        if let Some(sess) = g.auth_sessions.get(&auth_session) {
            if sess.revoked {
                return ActorAccessState {
                    allowed: false,
                    deny_code: Some(WireErrorCode::Revoked),
                    effective_expires_at_ms: eff_exp,
                    now_ms: now,
                };
            }
            let sess_exp = match (sess.idle_until_ms, sess.absolute_until_ms) {
                (Some(i), Some(a)) => Some(i.min(a)),
                (Some(i), None) => Some(i),
                (None, Some(a)) => Some(a),
                (None, None) => None,
            };
            if let Some(exp) = sess_exp {
                if now >= exp {
                    return ActorAccessState {
                        allowed: false,
                        deny_code: Some(WireErrorCode::SessionExpired),
                        effective_expires_at_ms: Some(exp),
                        now_ms: now,
                    };
                }
                eff_exp = Some(eff_exp.map_or(exp, |cur| cur.min(exp)));
            }
        }
    }

    ActorAccessState {
        allowed: true,
        deny_code: None,
        effective_expires_at_ms: eff_exp,
        now_ms: now,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod pg_wal {
    use super::*;
    use crate::db::{
        RolePosture, COLLAB_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, RUNTIME_ROLE_POSTURE_SQL,
        SET_COLLAB_ROLE_SQL,
    };
    use postgres::{Client, Transaction};

    const BIND_SCOPE_GUCS_SQL: &str = "\
SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
       pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
       pg_catalog.set_config('maktab.region', $3::text, true)";

    /// Production PostgreSQL 16 [`RoomWalStore`] using a `NOINHERIT` runtime login whose
    /// single membership is `maktab_collab` (`WITH INHERIT FALSE, SET TRUE`).
    pub struct PostgresRoomWalStore {
        client: Mutex<Client>,
    }

    impl PostgresRoomWalStore {
        pub fn new(client: Client) -> Self {
            Self {
                client: Mutex::new(client),
            }
        }

        pub fn verify_role_posture(&self) -> Result<(), CollabError> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let row = client
                .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&COLLAB_SERVICE_ROLE])
                .map_err(|_| CollabError::PermissionDenied)?;
            let posture = RolePosture {
                login_privileged: row.get(0),
                login_inherits: row.get(1),
                member_of: row.get(2),
                disallowed_grants: row.get(3),
                direct_grants: row.get(4),
                login_owns: row.get(5),
                service_privileged: row.get(6),
                service_memberships: row.get(7),
                service_owns: row.get(8),
            };
            posture
                .verify(COLLAB_SERVICE_ROLE)
                .map_err(|_| CollabError::PermissionDenied)
        }
    }

    fn begin_tx<'a>(
        client: &'a mut Client,
        scope: RoomScope,
    ) -> Result<Transaction<'a>, WireErrorCode> {
        let mut tx = client
            .transaction()
            .map_err(|_| WireErrorCode::Unavailable)?;
        tx.execute(SET_COLLAB_ROLE_SQL, &[])
            .map_err(|_| WireErrorCode::Denied)?;
        tx.execute(PIN_SEARCH_PATH_SQL, &[])
            .map_err(|_| WireErrorCode::Denied)?;
        let t = scope.tenant_id.0.to_string();
        let w = scope.workspace_id.0.to_string();
        let r = scope.region.as_str();
        tx.execute(BIND_SCOPE_GUCS_SQL, &[&t, &w, &r])
            .map_err(|_| WireErrorCode::Denied)?;
        Ok(tx)
    }

    fn map_pg_err(err: &postgres::Error) -> WireErrorCode {
        if let Some(db) = err.as_db_error() {
            match db.code().code() {
                "MK503" => return WireErrorCode::Unavailable,
                "MK412" => return WireErrorCode::LeaseLost,
                "MK404" => return WireErrorCode::Denied,
                "MK409" => return WireErrorCode::DuplicateConflict,
                "MK401" => return WireErrorCode::Denied,
                "23505" => return WireErrorCode::DuplicateConflict,
                "42501" => return WireErrorCode::Denied,
                _ => {}
            }
        }
        WireErrorCode::Unavailable
    }

    fn parse_digest(v: Vec<u8>) -> Result<Digest, WireErrorCode> {
        let arr: [u8; 32] = v.try_into().map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        Ok(Digest(arr))
    }

    fn parse_deny_reason(allowed: bool, reason: Option<&str>) -> Option<WireErrorCode> {
        if allowed {
            return None;
        }
        match reason {
            Some("session_expired") => Some(WireErrorCode::SessionExpired),
            _ => Some(WireErrorCode::Revoked),
        }
    }

    impl RoomWalStore for PostgresRoomWalStore {
        fn create_room(&self, room: RoomRow, cp: CheckpointRecord) -> Result<(), WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, room.scope)?;

            // Check live workspace/item access, trash, & restore fence state under FOR SHARE lock.
            let access = tx
                .query_opt(
                    "SELECT acl_epoch, restore_generation, reconcile_pending, identity_fenced, \
                            encryption_mode, home_region, trashed \
                       FROM collab_room_access_state_locked($1)",
                    &[&room.scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?
                .ok_or(WireErrorCode::Denied)?;
            let acl_epoch: i64 = access.get(0);
            let restore_gen: Uuid = access.get(1);
            let reconcile_pending: bool = access.get(2);
            let identity_fenced: bool = access.get(3);
            let mode: String = access.get(4);
            let region_str: String = access.get(5);
            let trashed: bool = access.get(6);
            if reconcile_pending || identity_fenced {
                return Err(WireErrorCode::Unavailable);
            }
            if mode != "standard" || trashed {
                return Err(WireErrorCode::Denied);
            }
            if region_str != room.scope.region.as_str() {
                return Err(WireErrorCode::RegionMismatch);
            }

            let schema_i16 = i16::try_from(room.schema).map_err(|_| WireErrorCode::InvalidFrame)?;
            let epoch_i32 = i32::try_from(room.epoch).map_err(|_| WireErrorCode::InvalidFrame)?;
            let policy_i64 =
                i64::try_from(room.policy_rev).map_err(|_| WireErrorCode::InvalidFrame)?;

            // 1. Insert room row with checkpoint_id NULL first, then verified checkpoint, then link.
            tx.execute(
                "INSERT INTO collab_rooms \
                    (tenant_id, workspace_id, doc_id, home_region, codec, schema_ver, epoch, \
                     head_lsn, floor_lsn, manifest_digest, acl_generation, restore_generation, \
                     policy_rev, writer_fence) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, 0, 0, $8, $9, $10, $11, 0)",
                &[
                    &room.scope.tenant_id.0,
                    &room.scope.workspace_id.0,
                    &room.scope.doc_id.0,
                    &room.scope.region.as_str(),
                    &room.codec.as_str(),
                    &schema_i16,
                    &epoch_i32,
                    &room.manifest_digest.0.as_slice(),
                    &acl_epoch,
                    &restore_gen,
                    &policy_i64,
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            let at_lsn_i64 = i64::try_from(cp.at_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let byte_len_i64 =
                i64::try_from(cp.byte_len).map_err(|_| WireErrorCode::InvalidFrame)?;
            let hwm_json =
                serde_json::to_string(&cp.peer_hwm).map_err(|_| WireErrorCode::InvalidFrame)?;
            let pending_digest_slice: Option<&[u8]> =
                cp.pending_digest.as_ref().map(|d| d.0.as_slice());

            tx.execute(
                "INSERT INTO collab_checkpoints \
                    (tenant_id, workspace_id, doc_id, checkpoint_id, epoch, at_lsn, dek_id, \
                     stamp_vector, stamp_frontier, blob_handle, pending_blob_handle, \
                     manifest_digest, digest, pending_digest, byte_len, peer_hwm_json, \
                     cut_kind, status) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
                         ($16::text)::jsonb, $17, 'verified')",
                &[
                    &room.scope.tenant_id.0,
                    &room.scope.workspace_id.0,
                    &room.scope.doc_id.0,
                    &cp.checkpoint_id,
                    &epoch_i32,
                    &at_lsn_i64,
                    &cp.dek_id.0,
                    &cp.stamp.vector.as_slice(),
                    &cp.stamp.frontier.as_slice(),
                    &cp.blob_handle,
                    &cp.pending_blob_handle,
                    &cp.manifest_digest.0.as_slice(),
                    &cp.digest.0.as_slice(),
                    &pending_digest_slice,
                    &byte_len_i64,
                    &hwm_json,
                    &cp.cut_kind.as_str(),
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.execute(
                "UPDATE collab_rooms SET checkpoint_id = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                &[
                    &room.scope.tenant_id.0,
                    &room.scope.workspace_id.0,
                    &room.scope.doc_id.0,
                    &cp.checkpoint_id,
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.commit().map_err(|e| map_pg_err(&e))
        }

        fn load_room(&self, scope: RoomScope) -> Result<Option<RoomRow>, WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row_opt = tx
                .query_opt(
                    "SELECT r.codec, r.schema_ver, r.epoch, r.head_lsn, r.floor_lsn, \
                            r.checkpoint_id, r.prev_checkpoint_id, r.manifest_digest, \
                            r.acl_generation, r.restore_generation, r.policy_rev, \
                            r.writer_fence, r.lease_owner, \
                            floor(extract(epoch FROM r.lease_until) * 1000)::bigint \
                       FROM collab_rooms r \
                      WHERE r.tenant_id = $1 AND r.workspace_id = $2 AND r.doc_id = $3",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?;
            let Some(row) = row_opt else {
                tx.commit().map_err(|e| map_pg_err(&e))?;
                return Ok(None);
            };
            let access = tx
                .query_opt(
                    "SELECT acl_epoch, restore_generation, reconcile_pending, identity_fenced, \
                            encryption_mode, trashed \
                       FROM collab_room_access_state($1)",
                    &[&scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;

            // P2-3: a missing `collab_room_access_state` row means the backing `drive_items`
            // row (or workspace in this region) was permanently deleted -> fail closed!
            let Some(a) = access else {
                return Err(WireErrorCode::Denied);
            };

            let codec_str: String = row.get(0);
            let codec = Codec::from_code(&codec_str).ok_or(WireErrorCode::CodecMismatch)?;
            let schema_i16: i16 = row.get(1);
            let epoch_i32: i32 = row.get(2);
            let head_lsn_i64: i64 = row.get(3);
            let floor_lsn_i64: i64 = row.get(4);
            let checkpoint_id: Option<Uuid> = row.get(5);
            let prev_checkpoint_id: Option<Uuid> = row.get(6);
            let manifest_digest = parse_digest(row.get(7))?;
            let policy_rev = row.get::<_, i64>(10) as u64;
            let writer_fence = row.get::<_, i64>(11) as u64;
            let lease_owner: Option<Uuid> = row.get(12);
            let lease_until_ms: Option<i64> = row.get(13);
            let acl_gen = a.get::<_, i64>(0) as u64;
            let restore_gen: Uuid = a.get(1);
            let rec_pend: bool = a.get(2);
            let id_fenced: bool = a.get(3);
            let mode: String = a.get(4);
            let restore_fenced = rec_pend || id_fenced;
            let is_vault = mode != "standard";
            let trashed: bool = a.get(5);

            Ok(Some(RoomRow {
                scope,
                codec,
                schema: schema_i16 as u16,
                epoch: epoch_i32 as u32,
                head_lsn: head_lsn_i64 as u64,
                floor_lsn: floor_lsn_i64 as u64,
                checkpoint_id,
                prev_checkpoint_id,
                manifest_digest,
                acl_generation: acl_gen,
                restore_generation: restore_gen,
                policy_rev,
                writer_fence,
                lease_owner,
                lease_until_ms: lease_until_ms.map(|v| v.max(0) as u64),
                restore_fenced,
                is_vault,
                trashed,
            }))
        }

        fn check_actor_access(
            &self,
            scope: RoomScope,
            actor_id: ActorId,
            auth_session: AuthSessionRef,
        ) -> Result<ActorAccessState, WireErrorCode> {
            let Some((auth_kind, auth_id)) = auth_session.kind_and_id() else {
                return Err(WireErrorCode::Denied);
            };
            if auth_id.is_nil() {
                return Err(WireErrorCode::Denied);
            }
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT allowed, deny_reason, \
                            floor(extract(epoch FROM effective_expires_at) * 1000)::bigint, \
                            floor(extract(epoch FROM db_now) * 1000)::bigint \
                       FROM collab_actor_access_state($1, $2, $3)",
                    &[&actor_id.0, &auth_kind, &auth_id],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            let allowed: bool = row.get(0);
            let deny_reason: Option<String> = row.get(1);
            let eff_exp: Option<i64> = row.get(2);
            let db_now: i64 = row.get(3);
            Ok(ActorAccessState {
                allowed,
                deny_code: parse_deny_reason(allowed, deny_reason.as_deref()),
                effective_expires_at_ms: eff_exp.map(|v| v.max(0) as u64),
                now_ms: db_now.max(0) as u64,
            })
        }

        fn check_actors_access_batch(
            &self,
            scope: RoomScope,
            checks: &[(ActorId, AuthSessionRef)],
        ) -> Result<Vec<ActorAccessState>, WireErrorCode> {
            if checks.is_empty() {
                return Ok(Vec::new());
            }
            let mut actor_ids = Vec::with_capacity(checks.len());
            let mut auth_kinds: Vec<String> = Vec::with_capacity(checks.len());
            let mut auth_ids = Vec::with_capacity(checks.len());
            for &(actor_id, auth_session) in checks {
                let Some((kind, id)) = auth_session.kind_and_id() else {
                    return Err(WireErrorCode::Denied);
                };
                if id.is_nil() {
                    return Err(WireErrorCode::Denied);
                }
                actor_ids.push(actor_id.0);
                auth_kinds.push(String::from(kind));
                auth_ids.push(id);
            }
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let rows = tx
                .query(
                    "SELECT allowed, deny_reason, \
                            floor(extract(epoch FROM effective_expires_at) * 1000)::bigint, \
                            floor(extract(epoch FROM db_now) * 1000)::bigint \
                       FROM collab_actors_access_state($1, $2, $3)",
                    &[&actor_ids, &auth_kinds, &auth_ids],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            if rows.len() != checks.len() {
                return Err(WireErrorCode::Unavailable);
            }
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let allowed: bool = row.get(0);
                let deny_reason: Option<String> = row.get(1);
                let eff_exp: Option<i64> = row.get(2);
                let db_now: i64 = row.get(3);
                out.push(ActorAccessState {
                    allowed,
                    deny_code: parse_deny_reason(allowed, deny_reason.as_deref()),
                    effective_expires_at_ms: eff_exp.map(|v| v.max(0) as u64),
                    now_ms: db_now.max(0) as u64,
                });
            }
            Ok(out)
        }

        fn touch_web_session(
            &self,
            scope: RoomScope,
            actor_id: ActorId,
            session_id: Uuid,
        ) -> Result<Option<u64>, WireErrorCode> {
            if session_id.is_nil() {
                return Ok(None);
            }
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let actor_str = actor_id.0.to_string();
            tx.execute(
                "SELECT pg_catalog.set_config('maktab.actor_id', $1::text, true)",
                &[&actor_str],
            )
            .map_err(|e| map_pg_err(&e))?;
            let row = tx
                .query_one(
                    "SELECT floor(extract(epoch FROM collab_touch_web_session($1, $2, 1800)) * 1000)::bigint",
                    &[&actor_id.0, &session_id],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            let new_idle: Option<i64> = row.get(0);
            Ok(new_idle.map(|v| v.max(0) as u64))
        }

        fn acquire_lease(
            &self,
            scope: RoomScope,
            owner: Uuid,
            ttl_ms: u64,
        ) -> Result<AcquiredLease, WireErrorCode> {
            let ttl_i32 = i32::try_from(ttl_ms).map_err(|_| WireErrorCode::InvalidFrame)?;
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT writer_fence, \
                            floor(extract(epoch FROM lease_until) * 1000)::bigint, \
                            acl_epoch, restore_generation \
                       FROM collab_room_acquire_lease($1, $2, $3)",
                    &[&scope.doc_id.0, &owner, &ttl_i32],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok(AcquiredLease {
                owner,
                writer_fence: row.get::<_, i64>(0) as u64,
                lease_until_ms: row.get::<_, i64>(1).max(0) as u64,
                acl_generation: row.get::<_, i64>(2) as u64,
                restore_generation: row.get(3),
            })
        }

        fn renew_lease(
            &self,
            scope: RoomScope,
            owner: Uuid,
            writer_fence: u64,
            ttl_ms: u64,
        ) -> Result<RenewedLease, WireErrorCode> {
            let fence_i64 = i64::try_from(writer_fence).map_err(|_| WireErrorCode::InvalidFrame)?;
            let ttl_i32 = i32::try_from(ttl_ms).map_err(|_| WireErrorCode::InvalidFrame)?;
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT floor(extract(epoch FROM lease_until) * 1000)::bigint, \
                            acl_epoch, restore_generation \
                       FROM collab_room_renew_lease($1, $2, $3, $4)",
                    &[&scope.doc_id.0, &owner, &fence_i64, &ttl_i32],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok(RenewedLease {
                lease_until_ms: row.get::<_, i64>(0).max(0) as u64,
                acl_generation: row.get::<_, i64>(1) as u64,
                restore_generation: row.get(2),
            })
        }

        fn lookup_receipt(
            &self,
            scope: RoomScope,
            op_id: OperationId,
        ) -> Result<Option<ReceiptRow>, WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row_opt = tx
                .query_opt(
                    "SELECT actor_id, request_hash, epoch, lsn, ack_vector \
                       FROM collab_receipts \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND op_id = $4",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &scope.doc_id.0,
                        &op_id.0,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            let Some(row) = row_opt else {
                return Ok(None);
            };
            Ok(Some(ReceiptRow {
                op_id,
                actor_id: ActorId(row.get(0)),
                request_hash: parse_digest(row.get(1))?,
                epoch: row.get::<_, i32>(2) as u32,
                lsn: row.get::<_, i64>(3) as u64,
                ack_vector: row.get(4),
            }))
        }

        fn load_peer_hwm(
            &self,
            scope: RoomScope,
            peer: PeerId,
        ) -> Result<PeerHighWater, WireErrorCode> {
            let peer_i64 = i64::try_from(peer.0).map_err(|_| WireErrorCode::InvalidFrame)?;
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row_opt = tx
                .query_opt(
                    "SELECT last_counter, last_clock \
                       FROM collab_peer_hwm \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND peer_id = $4",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &scope.doc_id.0,
                        &peer_i64,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok(match row_opt {
                Some(r) => PeerHighWater {
                    last_counter: r.get::<_, i64>(0) as u64,
                    last_clock: r.get::<_, i64>(1) as u64,
                },
                None => PeerHighWater::default(),
            })
        }

        fn commit_change_atomic(
            &self,
            input: WalCommitInput,
            cipher_key: &RoomCipherKey,
            rng: &dyn SecureRandom,
        ) -> Result<WalCommitResult, WireErrorCode> {
            let expected_head_i64 =
                i64::try_from(input.expected_head_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let new_lsn = input
                .expected_head_lsn
                .checked_add(1)
                .ok_or(WireErrorCode::BudgetExceeded)?;
            let new_lsn_i64 = i64::try_from(new_lsn).map_err(|_| WireErrorCode::BudgetExceeded)?;
            let epoch_i32 =
                i32::try_from(input.expected_epoch).map_err(|_| WireErrorCode::InvalidFrame)?;
            let fence_i64 =
                i64::try_from(input.expected_fence).map_err(|_| WireErrorCode::InvalidFrame)?;
            let policy_i64 = i64::try_from(input.expected_policy_rev)
                .map_err(|_| WireErrorCode::InvalidFrame)?;
            let peer_i64 = i64::try_from(input.peer.0).map_err(|_| WireErrorCode::InvalidFrame)?;
            let counter_i64 =
                i64::try_from(input.peer_counter).map_err(|_| WireErrorCode::InvalidFrame)?;
            let clock_i64 =
                i64::try_from(input.peer_clock).map_err(|_| WireErrorCode::InvalidFrame)?;

            let encrypted_intent = seal_collab_payload(
                cipher_key,
                rng,
                input.scope.tenant_id,
                input.scope.workspace_id,
                input.scope.doc_id,
                input.expected_epoch,
                new_lsn,
                CollabPayloadKind::WalIntent,
                &input.intent_json,
            )
            .map_err(|_| WireErrorCode::Unavailable)?;
            let encrypted_raw = seal_collab_payload(
                cipher_key,
                rng,
                input.scope.tenant_id,
                input.scope.workspace_id,
                input.scope.doc_id,
                input.expected_epoch,
                new_lsn,
                CollabPayloadKind::WalRaw,
                &input.raw,
            )
            .map_err(|_| WireErrorCode::Unavailable)?;
            let encrypted_event = seal_collab_payload(
                cipher_key,
                rng,
                input.scope.tenant_id,
                input.scope.workspace_id,
                input.scope.doc_id,
                input.expected_epoch,
                new_lsn,
                CollabPayloadKind::OutboxEvent,
                &input.outbox_payload,
            )
            .map_err(|_| WireErrorCode::Unavailable)?;

            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, input.scope)?;

            // Lock workspace row FOR SHARE first (same lock order as Drive sharing/trash),
            // then check restore-fence, Standard mode, non-trashed chain, and live ACL/restore.
            let access = tx
                .query_opt(
                    "SELECT acl_epoch, restore_generation, reconcile_pending, identity_fenced, \
                            encryption_mode, trashed \
                       FROM collab_room_access_state_locked($1)",
                    &[&input.scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?
                .ok_or(WireErrorCode::Denied)?;
            let live_acl: i64 = access.get(0);
            let live_restore: Uuid = access.get(1);
            let rec_pend: bool = access.get(2);
            let id_fenced: bool = access.get(3);
            let mode: String = access.get(4);
            let trashed: bool = access.get(5);
            if rec_pend || id_fenced {
                return Err(WireErrorCode::Unavailable);
            }
            if mode != "standard" || trashed {
                return Err(WireErrorCode::Denied);
            }
            if live_acl as u64 != input.expected_acl_generation
                || live_restore != input.expected_restore_generation
            {
                return Err(WireErrorCode::Revoked);
            }

            // P1-1 & A3: Check the actor's live workspace membership AND required backing login
            // session against the DATABASE clock inside this same transaction AFTER the workspace
            // FOR SHARE lock.
            let Some((auth_kind, auth_id)) = input.auth_session.kind_and_id() else {
                return Err(WireErrorCode::Denied);
            };
            if auth_id.is_nil() {
                return Err(WireErrorCode::Denied);
            }
            let actor_row = tx
                .query_one(
                    "SELECT allowed, deny_reason FROM collab_actor_access_state($1, $2, $3)",
                    &[&input.actor_id.0, &auth_kind, &auth_id],
                )
                .map_err(|e| map_pg_err(&e))?;
            let actor_allowed: bool = actor_row.get(0);
            if !actor_allowed {
                let deny_reason: Option<String> = actor_row.get(1);
                return Err(parse_deny_reason(false, deny_reason.as_deref())
                    .unwrap_or(WireErrorCode::Revoked));
            }

            // Advance head_lsn and sync live acl_generation / restore_generation on the room row
            // so an unrelated sharing change or completed restore never requires a new lease.
            let updated = tx
                .query_opt(
                    "UPDATE collab_rooms \
                        SET head_lsn = $9, \
                            acl_generation = $10, \
                            restore_generation = $11 \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                        AND lease_owner = $4 AND writer_fence = $5 \
                        AND lease_until > pg_catalog.clock_timestamp() \
                        AND epoch = $6 AND head_lsn = $7 AND policy_rev = $8 \
                     RETURNING floor(extract(epoch FROM pg_catalog.clock_timestamp()) * 1000)::bigint",
                    &[
                        &input.scope.tenant_id.0,
                        &input.scope.workspace_id.0,
                        &input.scope.doc_id.0,
                        &input.lease_owner,
                        &fence_i64,
                        &epoch_i32,
                        &expected_head_i64,
                        &policy_i64,
                        &new_lsn_i64,
                        &live_acl,
                        &live_restore,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            let Some(u_row) = updated else {
                return Err(WireErrorCode::LeaseLost);
            };
            let committed_at_ms = u_row.get::<_, i64>(0).max(0) as u64;
            let active_dek = cipher_key.dek_id.0;

            // C8 + B1: Enforce strictly advancing durable peer counter AND engine clock inside the
            // Postgres commit transaction so overlapping replays under fresh op_ids fail closed,
            // allowing equal-clock commits ONLY for verified Yrs deletion-only updates.
            if input.allows_equal_clock_delete {
                if input.peer_counter == 0 {
                    return Err(WireErrorCode::DuplicateConflict);
                }
            } else if input.peer_clock == 0 {
                return Err(WireErrorCode::DuplicateConflict);
            }
            let hwm_row = tx
                .query_opt(
                    "SELECT last_counter, last_clock \
                       FROM collab_peer_hwm \
                      WHERE tenant_id = $1 AND workspace_id = $2 \
                        AND doc_id = $3 AND peer_id = $4 \
                      FOR UPDATE",
                    &[
                        &input.scope.tenant_id.0,
                        &input.scope.workspace_id.0,
                        &input.scope.doc_id.0,
                        &peer_i64,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            if let Some(hr) = hwm_row {
                let prev_counter = hr.get::<_, i64>(0).max(0) as u64;
                let prev_clock = hr.get::<_, i64>(1).max(0) as u64;
                let clock_bad = if input.allows_equal_clock_delete {
                    input.peer_clock < prev_clock
                } else {
                    input.peer_clock <= prev_clock
                };
                if (input.peer_counter > 0 && input.peer_counter <= prev_counter) || clock_bad {
                    return Err(WireErrorCode::DuplicateConflict);
                }
            }

            tx.execute(
                "INSERT INTO collab_changes \
                    (tenant_id, workspace_id, doc_id, lsn, epoch, op_id, peer_id, actor_id, \
                     dek_id, base_vector, base_frontier, encrypted_intent, encrypted_raw, \
                     raw_sha256, policy_rev) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
                &[
                    &input.scope.tenant_id.0,
                    &input.scope.workspace_id.0,
                    &input.scope.doc_id.0,
                    &new_lsn_i64,
                    &epoch_i32,
                    &input.op_id.0,
                    &peer_i64,
                    &input.actor_id.0,
                    &active_dek,
                    &input.base_vector.as_slice(),
                    &input.base_frontier.as_slice(),
                    &encrypted_intent.as_slice(),
                    &encrypted_raw.as_slice(),
                    &input.raw_sha256.0.as_slice(),
                    &policy_i64,
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.execute(
                "INSERT INTO collab_receipts \
                    (tenant_id, workspace_id, doc_id, op_id, actor_id, request_hash, \
                     epoch, lsn, ack_vector) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                &[
                    &input.scope.tenant_id.0,
                    &input.scope.workspace_id.0,
                    &input.scope.doc_id.0,
                    &input.op_id.0,
                    &input.actor_id.0,
                    &input.request_hash.0.as_slice(),
                    &epoch_i32,
                    &new_lsn_i64,
                    &input.ack_vector.as_slice(),
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.execute(
                "INSERT INTO collab_peer_hwm \
                    (tenant_id, workspace_id, doc_id, peer_id, last_counter, last_clock) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (tenant_id, workspace_id, doc_id, peer_id) DO UPDATE \
                    SET last_counter = greatest(collab_peer_hwm.last_counter, EXCLUDED.last_counter), \
                        last_clock = greatest(collab_peer_hwm.last_clock, EXCLUDED.last_clock), \
                        updated_at = pg_catalog.clock_timestamp()",
                &[
                    &input.scope.tenant_id.0,
                    &input.scope.workspace_id.0,
                    &input.scope.doc_id.0,
                    &peer_i64,
                    &counter_i64,
                    &clock_i64,
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.execute(
                "INSERT INTO collab_outbox \
                    (tenant_id, workspace_id, doc_id, event_id, lsn, dek_id, encrypted_event) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
                &[
                    &input.scope.tenant_id.0,
                    &input.scope.workspace_id.0,
                    &input.scope.doc_id.0,
                    &input.outbox_event_id,
                    &new_lsn_i64,
                    &active_dek,
                    &encrypted_event.as_slice(),
                ],
            )
            .map_err(|e| map_pg_err(&e))?;

            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok(WalCommitResult {
                lsn: new_lsn,
                committed_at_ms,
            })
        }

        fn read_tail(
            &self,
            scope: RoomScope,
            after_lsn: u64,
            up_to_lsn: Option<u64>,
            cipher_key: &RoomCipherKey,
        ) -> Result<Vec<WalChangeRow>, WireErrorCode> {
            let after_i64 = i64::try_from(after_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let up_to_i64 = up_to_lsn
                .map(|v| i64::try_from(v).unwrap_or(i64::MAX))
                .unwrap_or(i64::MAX);
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let rows = tx
                .query(
                    "SELECT lsn, epoch, op_id, peer_id, actor_id, dek_id, base_vector, \
                            base_frontier, encrypted_intent, encrypted_raw, raw_sha256, \
                            policy_rev, floor(extract(epoch FROM committed_at) * 1000)::bigint \
                       FROM collab_changes \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                        AND lsn > $4 AND lsn <= $5 \
                      ORDER BY lsn ASC",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &scope.doc_id.0,
                        &after_i64,
                        &up_to_i64,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let lsn = row.get::<_, i64>(0) as u64;
                let epoch = row.get::<_, i32>(1) as u32;
                let row_dek = KeyId(row.get(5));
                let encrypted_intent: Vec<u8> = row.get(8);
                let encrypted_raw: Vec<u8> = row.get(9);
                let intent_json = open_collab_payload_with_dek(
                    cipher_key,
                    row_dek,
                    scope.tenant_id,
                    scope.workspace_id,
                    scope.doc_id,
                    epoch,
                    lsn,
                    CollabPayloadKind::WalIntent,
                    &encrypted_intent,
                )
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
                let raw = open_collab_payload_with_dek(
                    cipher_key,
                    row_dek,
                    scope.tenant_id,
                    scope.workspace_id,
                    scope.doc_id,
                    epoch,
                    lsn,
                    CollabPayloadKind::WalRaw,
                    &encrypted_raw,
                )
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
                out.push(WalChangeRow {
                    lsn,
                    epoch,
                    op_id: OperationId(row.get(2)),
                    peer: PeerId(row.get::<_, i64>(3) as u64),
                    actor_id: ActorId(row.get(4)),
                    dek_id: row_dek,
                    base_vector: row.get(6),
                    base_frontier: row.get(7),
                    intent_json,
                    raw,
                    raw_sha256: parse_digest(row.get(10))?,
                    policy_rev: row.get::<_, i64>(11) as u64,
                    committed_at_ms: row.get::<_, i64>(12).max(0) as u64,
                });
            }
            Ok(out)
        }

        fn read_undispatched_outbox(
            &self,
            scope: RoomScope,
            cipher_key: &RoomCipherKey,
        ) -> Result<Vec<OutboxRow>, WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let rows = tx
                .query(
                    "SELECT o.event_id, o.lsn, o.dek_id, o.encrypted_event, \
                            coalesce( \
                                c.epoch, \
                                (SELECT rc.epoch FROM collab_receipts rc \
                                  WHERE rc.tenant_id = o.tenant_id \
                                    AND rc.workspace_id = o.workspace_id \
                                    AND rc.doc_id = o.doc_id \
                                    AND rc.lsn = o.lsn \
                                  LIMIT 1), \
                                r.epoch \
                            ) \
                       FROM collab_outbox o \
                       JOIN collab_rooms r \
                         ON r.tenant_id = o.tenant_id AND r.workspace_id = o.workspace_id \
                        AND r.doc_id = o.doc_id \
                       LEFT JOIN collab_changes c \
                         ON c.tenant_id = o.tenant_id AND c.workspace_id = o.workspace_id \
                        AND c.doc_id = o.doc_id AND c.lsn = o.lsn \
                      WHERE o.tenant_id = $1 AND o.workspace_id = $2 AND o.doc_id = $3 \
                        AND o.dispatched_at IS NULL \
                      ORDER BY o.lsn ASC, o.event_id ASC",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let lsn = row.get::<_, i64>(1) as u64;
                let row_dek = KeyId(row.get(2));
                let enc: Vec<u8> = row.get(3);
                let epoch = row.get::<_, i32>(4) as u32;
                let payload = open_collab_payload_with_dek(
                    cipher_key,
                    row_dek,
                    scope.tenant_id,
                    scope.workspace_id,
                    scope.doc_id,
                    epoch,
                    lsn,
                    CollabPayloadKind::OutboxEvent,
                    &enc,
                )
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
                out.push(OutboxRow {
                    event_id: row.get(0),
                    lsn,
                    dek_id: row_dek,
                    payload,
                    dispatched_at_ms: None,
                });
            }
            Ok(out)
        }

        fn mark_outbox_dispatched(
            &self,
            scope: RoomScope,
            event_id: Uuid,
        ) -> Result<(), WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            tx.execute(
                "UPDATE collab_outbox SET dispatched_at = pg_catalog.clock_timestamp() \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND event_id = $4",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &scope.doc_id.0,
                    &event_id,
                ],
            )
            .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))
        }

        fn stage_checkpoint(
            &self,
            scope: RoomScope,
            cp: CheckpointRecord,
        ) -> Result<(), WireErrorCode> {
            let epoch_i32 = i32::try_from(cp.epoch).map_err(|_| WireErrorCode::InvalidFrame)?;
            let at_lsn_i64 = i64::try_from(cp.at_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let byte_len_i64 =
                i64::try_from(cp.byte_len).map_err(|_| WireErrorCode::InvalidFrame)?;
            let hwm_json =
                serde_json::to_string(&cp.peer_hwm).map_err(|_| WireErrorCode::InvalidFrame)?;
            let pend_slice: Option<&[u8]> = cp.pending_digest.as_ref().map(|d| d.0.as_slice());
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            tx.execute(
                "INSERT INTO collab_checkpoints \
                    (tenant_id, workspace_id, doc_id, checkpoint_id, epoch, at_lsn, dek_id, \
                     stamp_vector, stamp_frontier, blob_handle, pending_blob_handle, \
                     manifest_digest, digest, pending_digest, byte_len, peer_hwm_json, \
                     cut_kind, status) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
                         ($16::text)::jsonb, $17, 'staged')",
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &scope.doc_id.0,
                    &cp.checkpoint_id,
                    &epoch_i32,
                    &at_lsn_i64,
                    &cp.dek_id.0,
                    &cp.stamp.vector.as_slice(),
                    &cp.stamp.frontier.as_slice(),
                    &cp.blob_handle,
                    &cp.pending_blob_handle,
                    &cp.manifest_digest.0.as_slice(),
                    &cp.digest.0.as_slice(),
                    &pend_slice,
                    &byte_len_i64,
                    &hwm_json,
                    &cp.cut_kind.as_str(),
                ],
            )
            .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))
        }

        fn load_checkpoint(
            &self,
            scope: RoomScope,
            checkpoint_id: Uuid,
        ) -> Result<Option<CheckpointRecord>, WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row_opt = tx
                .query_opt(
                    "SELECT c.epoch, c.at_lsn, c.dek_id, c.stamp_vector, c.stamp_frontier, \
                            c.blob_handle, c.pending_blob_handle, c.manifest_digest, \
                            c.digest, c.pending_digest, c.byte_len, c.peer_hwm_json::text, \
                            c.cut_kind, c.status, r.codec, r.schema_ver \
                       FROM collab_checkpoints c \
                       JOIN collab_rooms r \
                         ON r.tenant_id = c.tenant_id AND r.workspace_id = c.workspace_id \
                        AND r.doc_id = c.doc_id \
                      WHERE c.tenant_id = $1 AND c.workspace_id = $2 \
                        AND c.doc_id = $3 AND c.checkpoint_id = $4",
                    &[
                        &scope.tenant_id.0,
                        &scope.workspace_id.0,
                        &scope.doc_id.0,
                        &checkpoint_id,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            let Some(row) = row_opt else {
                return Ok(None);
            };
            let epoch = row.get::<_, i32>(0) as u32;
            let dek_id = KeyId(row.get(2));
            let codec_str: String = row.get(14);
            let codec = Codec::from_code(&codec_str).ok_or(WireErrorCode::CodecMismatch)?;
            let schema = row.get::<_, i16>(15) as u16;
            let hwm_str: String = row.get(11);
            let peer_hwm: BTreeMap<u64, u64> = serde_json::from_str(&hwm_str).unwrap_or_default();
            let cut_kind = match row.get::<_, String>(12).as_str() {
                "shallow" => CheckpointCutKind::Shallow,
                _ => CheckpointCutKind::Full,
            };
            let status = match row.get::<_, String>(13).as_str() {
                "verified" => CheckpointStatus::Verified,
                "archived" => CheckpointStatus::Archived,
                "superseded" => CheckpointStatus::Superseded,
                _ => CheckpointStatus::Staged,
            };
            let pending_digest = row
                .get::<_, Option<Vec<u8>>>(9)
                .map(parse_digest)
                .transpose()?;
            Ok(Some(CheckpointRecord {
                checkpoint_id,
                epoch,
                at_lsn: row.get::<_, i64>(1) as u64,
                dek_id,
                stamp: Stamp {
                    codec,
                    schema,
                    epoch,
                    vector: row.get(3),
                    frontier: row.get(4),
                },
                blob_handle: row.get(5),
                pending_blob_handle: row.get(6),
                manifest_digest: parse_digest(row.get(7))?,
                digest: parse_digest(row.get(8))?,
                pending_digest,
                byte_len: row.get::<_, i64>(10) as u64,
                peer_hwm,
                cut_kind,
                status,
            }))
        }

        fn cas_publish_full_checkpoint(
            &self,
            input: FullCheckpointPublishInput,
        ) -> Result<(), WireErrorCode> {
            let epoch_i32 =
                i32::try_from(input.expected_epoch).map_err(|_| WireErrorCode::InvalidFrame)?;
            let fence_i64 =
                i64::try_from(input.expected_fence).map_err(|_| WireErrorCode::InvalidFrame)?;
            let floor_i64 =
                i64::try_from(input.new_floor_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, input.scope)?;
            if let Some(prev_id) = input.prev_verified_checkpoint_id {
                let prev_exists = tx
                    .query_opt(
                        "SELECT 1 FROM collab_checkpoints \
                          WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                            AND checkpoint_id = $4 AND status IN ('verified', 'archived')",
                        &[
                            &input.scope.tenant_id.0,
                            &input.scope.workspace_id.0,
                            &input.scope.doc_id.0,
                            &prev_id,
                        ],
                    )
                    .map_err(|e| map_pg_err(&e))?;
                if prev_exists.is_none() {
                    return Err(WireErrorCode::CorruptCheckpoint);
                }
            }
            let cp_updated = tx
                .execute(
                    "UPDATE collab_checkpoints SET status = 'verified' \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                        AND checkpoint_id = $4 AND epoch = $5 AND cut_kind = 'full' \
                        AND at_lsn = $6",
                    &[
                        &input.scope.tenant_id.0,
                        &input.scope.workspace_id.0,
                        &input.scope.doc_id.0,
                        &input.checkpoint_id,
                        &epoch_i32,
                        &floor_i64,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            if cp_updated != 1 {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
            let count = tx
                .execute(
                    "UPDATE collab_rooms \
                        SET prev_checkpoint_id = coalesce($8, checkpoint_id), \
                            checkpoint_id = $6, \
                            floor_lsn = $7 \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 \
                        AND epoch = $4 AND writer_fence = $5 AND head_lsn >= $7 \
                        AND lease_owner = $9 \
                        AND lease_until > pg_catalog.clock_timestamp()",
                    &[
                        &input.scope.tenant_id.0,
                        &input.scope.workspace_id.0,
                        &input.scope.doc_id.0,
                        &epoch_i32,
                        &fence_i64,
                        &input.checkpoint_id,
                        &floor_i64,
                        &input.prev_verified_checkpoint_id,
                        &input.lease_owner,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            if count != 1 {
                return Err(WireErrorCode::LeaseLost);
            }
            tx.commit().map_err(|e| map_pg_err(&e))
        }

        fn prune_covered_changes(
            &self,
            scope: RoomScope,
            expected_fence: u64,
            up_to_lsn: u64,
        ) -> Result<u64, WireErrorCode> {
            let fence_i64 =
                i64::try_from(expected_fence).map_err(|_| WireErrorCode::InvalidFrame)?;
            let up_to_i64 = i64::try_from(up_to_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT collab_prune_covered_changes($1, $2, $3)",
                    &[&scope.doc_id.0, &fence_i64, &up_to_i64],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok(row.get::<_, i64>(0).max(0) as u64)
        }

        fn cas_publish_shallow_epoch(
            &self,
            scope: RoomScope,
            lease_owner: Uuid,
            expected_epoch: u32,
            expected_fence: u64,
            expected_head_lsn: u64,
            archived_checkpoint_id: Uuid,
            shallow_checkpoint_id: Uuid,
        ) -> Result<(u32, u64), WireErrorCode> {
            let old_epoch_i32 =
                i32::try_from(expected_epoch).map_err(|_| WireErrorCode::InvalidFrame)?;
            let old_fence_i64 =
                i64::try_from(expected_fence).map_err(|_| WireErrorCode::InvalidFrame)?;
            let head_lsn_i64 =
                i64::try_from(expected_head_lsn).map_err(|_| WireErrorCode::InvalidFrame)?;

            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT new_epoch, new_fence \
                       FROM collab_room_publish_shallow_epoch($1, $2, $3, $4, $5, $6, $7)",
                    &[
                        &scope.doc_id.0,
                        &lease_owner,
                        &old_epoch_i32,
                        &old_fence_i64,
                        &head_lsn_i64,
                        &archived_checkpoint_id,
                        &shallow_checkpoint_id,
                    ],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok((row.get::<_, i32>(0) as u32, row.get::<_, i64>(1) as u64))
        }

        fn hot_tail_stats(&self, scope: RoomScope) -> Result<(u64, u64), WireErrorCode> {
            let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
            let mut tx = begin_tx(&mut client, scope)?;
            let row = tx
                .query_one(
                    "SELECT count(*)::bigint, \
                            coalesce(sum(octet_length(encrypted_raw) + octet_length(encrypted_intent)), 0)::bigint \
                       FROM collab_changes \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                    &[&scope.tenant_id.0, &scope.workspace_id.0, &scope.doc_id.0],
                )
                .map_err(|e| map_pg_err(&e))?;
            tx.commit().map_err(|e| map_pg_err(&e))?;
            Ok((
                row.get::<_, i64>(0).max(0) as u64,
                row.get::<_, i64>(1).max(0) as u64,
            ))
        }
    }
}
