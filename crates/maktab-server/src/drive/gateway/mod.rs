//! Regional Drive signed blob grants, primary-backed authorization, two-phase finalize
//! commit, external object-locked revocation ledger, and PostgreSQL store (`S03-01`).
//!
//! Hard sovereignty & security invariants:
//! - Only `BlobRegion::Eu` and `BlobRegion::Us` may issue R2 grants or run the R2
//!   authorizer. `HomeRegion::MeKsa` streams exclusively from KSA-local S3 and never
//!   routes blobs through Cloudflare R2.
//! - Authorization and revocation are keyed per `(tenant_id, workspace_id, doc_id, subject_id)`
//!   so revoking a share link increments ONLY that link's generation without locking out
//!   the document owner or other active recipients.
//! - Finalize is strictly two-phase: Phase 1 (`authorize_locked`) verifies ownership
//!   (`doc_id` + `target_version`) and server-computed part digest chain without moving
//!   the live version pointer; Phase 2 (`commit_finalize_locked`) runs ONLY after the
//!   Worker writes the assembled bytes to the published R2 key, then marks staged parts
//!   `committed = true` and flips the live pointer atomically.
//! - Audit chains are independent per tenant with fork protection (`(tenant_id, prev_hash)`).
//! - The authoritative revocation ledger lives OUTSIDE PostgreSQL in an append-only
//!   object-locked regional sink ([`RevocationLedgerSink`]) so restoring an older DB
//!   snapshot cannot roll back revocations.

pub mod authorize_blob;
pub mod grants;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg_store;

use crate::drive::acl::AclRevocation;
use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::blob_grant::{
    compute_parts_manifest_sha256, derive_staged_part_key as crypto_derive_staged_part_key,
    sha256_hex, workspace_blob_object_key, Es256KeyPair,
};
use maktab_crypto::jose::Es256PublicKey;
use maktab_crypto::SecretBytes;
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{BlobId, BlobPurpose, ItemId, StorageMac};
use maktab_protocol::drive_gateway::{
    pending_finalize_ttl_secs, BlobDenyReason, BlobMethod, BlobRegion, BlobRepresentation,
    ByteInterval, R2CostCounters, RolloutMode, StagedPartRef, MAX_BLOB_OBJECT_BYTES,
    MAX_STAGED_PARTS, ORPHAN_SWEEP_MIN_GRACE_SECS,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, TenantId, WorkspaceId};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// Canonical opaque workspace handle carried in signed grants (UUID string, never PII).
pub fn workspace_handle_for(workspace_id: WorkspaceId) -> String {
    workspace_id.0.to_string()
}

/// Forced RLS scope bound on every tenant/workspace database operation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RlsScope {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub region: HomeRegion,
}

/// Document-level storage metadata bound to S06-01 `drive_items` via composite FK and
/// addressed strictly via workspace-private `blob_id` / `storage_mac` (never plain SHA-256).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobDocumentRow {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub object_version: String,
    pub home_region: HomeRegion,
    pub blob_id: BlobId,
    pub storage_mac: StorageMac,
    pub total_bytes: u64,
    pub watermarked_tile_blob_id: Option<BlobId>,
    pub watermarked_tile_storage_mac: Option<StorageMac>,
    pub watermarked_tile_bytes: Option<u64>,
}

/// Per-share / per-actor access grant row locked on authorize, commit, and revoke.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessGrantRow {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    /// Opaque principal/link subject (e.g. `"owner:<uuid>"` or `"share:<share_uuid>"`).
    pub subject_id: String,
    pub actor_id: ActorId,
    pub role: DocumentRole,
    pub view_only: bool,
    pub generation: u64,
    pub revoked: bool,
    pub share_expires_at: Option<UnixTime>,
}

/// Staged upload part metadata awaiting verification and two-phase publish.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedPartRecord {
    pub upload_id: String,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub target_version: String,
    pub part_index: u32,
    pub range: ByteInterval,
    pub storage_key: String,
    pub expected_sha256: String,
    pub size_bytes: u64,
    pub expires_at: UnixTime,
    pub uploaded: bool,
    pub committed: bool,
}

/// Pending Phase-2 finalize record written on `POST /internal/blob/authorize` and consumed
/// on `POST /internal/blob/commit` after the Worker confirms storage write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingFinalizeRecord {
    pub decision_id: String,
    pub scope: RlsScope,
    pub doc_id: DocumentId,
    pub subject_id: String,
    pub actor_id: ActorId,
    pub upload_id: String,
    pub target_version: String,
    pub manifest_sha256: String,
    pub blob_id: BlobId,
    pub storage_mac: StorageMac,
    pub published_key: String,
    pub total_bytes: u64,
    pub expected_generation: u64,
    pub expected_epoch: u64,
    pub expires_at: UnixTime,
}

/// External append-only revocation ledger record stored OUTSIDE PostgreSQL so DB restores
/// cannot roll back revocations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevocationLedgerEntry {
    /// The entry's id. A Drive database records the ids of the entries it has applied
    /// (`drive_ledger_applied`) in the transaction of each change, so a restored database
    /// names exactly the ledgered changes it already has.
    pub entry_id: Uuid,
    pub region: BlobRegion,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub subject_id: String,
    /// For a blob-side revocation (`revoke_subject`), the access row's next generation.
    /// For a sharing-side revocation, the workspace ACL epoch the change raised.
    pub min_generation: u64,
    pub revoked_at: UnixTime,
    /// The access change itself, written by the sharing side (the Drive permissions
    /// service, the identity fence and the link service). The restore reconcile makes the
    /// change again on a database restored from before it. `None` for a blob-side
    /// revocation, which names only the access row and, for `share:`, the link.
    pub acl: Option<AclRevocation>,
    /// Every item of a permanent deletion ([`AclRevocation::Purged`] names its top item):
    /// one entry for the whole deletion, written in one append, so the ledger never holds
    /// part of one. Empty for every other entry.
    pub items: Vec<ItemId>,
}

/// Independent in-region object-locked WORM store for revocation ledger entries.
/// Production deployments bind this to an object-locked regional S3/R2 bucket separate from
/// PostgreSQL; DR restore runbooks read this ledger before reopening any restored database.
pub trait RevocationLedgerSink: Send + Sync {
    fn region(&self) -> BlobRegion;
    fn append_locked(&self, entry: &RevocationLedgerEntry) -> Result<String, BlobDenyReason>;
    fn read_all(&self) -> Result<Vec<RevocationLedgerEntry>, BlobDenyReason>;
}

struct WormLedgerState {
    entries: Vec<RevocationLedgerEntry>,
    failing: bool,
}

/// Append-only object-locked regional WORM ledger simulator (never rolled back by DB restores).
pub struct ObjectLockedLedgerSink {
    region: BlobRegion,
    state: Mutex<WormLedgerState>,
}

impl ObjectLockedLedgerSink {
    pub fn new(region: BlobRegion) -> Self {
        Self {
            region,
            state: Mutex::new(WormLedgerState {
                entries: Vec::new(),
                failing: false,
            }),
        }
    }

    pub fn set_failing(&self, failing: bool) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .failing = failing;
    }
}

impl RevocationLedgerSink for ObjectLockedLedgerSink {
    fn region(&self) -> BlobRegion {
        self.region
    }

    fn append_locked(&self, entry: &RevocationLedgerEntry) -> Result<String, BlobDenyReason> {
        if entry.region != self.region {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        let seq = guard.entries.len() + 1;
        guard.entries.push(entry.clone());
        Ok(format!(
            "worm/{}/revocations/{seq:012}.json",
            self.region.as_str()
        ))
    }

    fn read_all(&self) -> Result<Vec<RevocationLedgerEntry>, BlobDenyReason> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        Ok(guard.entries.clone())
    }
}

/// Immutable per-tenant hash-chained audit event (retained >= 12 months domestically).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HashChainedAuditEntry {
    pub seq: u64,
    pub timestamp: UnixTime,
    pub region: HomeRegion,
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub actor_id: ActorId,
    pub event: String,
    pub generation: u64,
    pub epoch: u64,
    pub prev_hash: String,
    pub entry_hash: String,
}

pub const GENESIS_AUDIT_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Compute canonical SHA-256 hash matching `0301_drive_blob_grants.sql::drive_audit_verify_insert`.
pub fn compute_audit_hash(entry: &HashChainedAuditEntry) -> String {
    let payload = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        entry.seq,
        entry.timestamp.secs(),
        entry.region.as_str(),
        entry.tenant_id.0,
        entry.workspace_id.0,
        entry.doc_id.0,
        entry.actor_id.0,
        entry.event,
        entry.generation,
        entry.epoch,
        entry.prev_hash,
    );
    sha256_hex(payload.as_bytes())
}

/// Verify hash-chain continuity and fork freedom for one tenant's audit trail.
pub fn verify_audit_chain(entries: &[HashChainedAuditEntry]) -> bool {
    let mut expected_prev = GENESIS_AUDIT_HASH;
    let mut tenant: Option<TenantId> = None;
    let mut seen_prev = HashSet::new();
    for (idx, entry) in entries.iter().enumerate() {
        if let Some(t) = tenant {
            if t != entry.tenant_id {
                return false;
            }
        } else {
            tenant = Some(entry.tenant_id);
        }
        if entry.seq != (idx as u64) + 1
            || entry.prev_hash != expected_prev
            || !seen_prev.insert(entry.prev_hash.clone())
        {
            return false;
        }
        let recomputed = compute_audit_hash(entry);
        if entry.entry_hash != recomputed {
            return false;
        }
        expected_prev = entry.entry_hash.as_str();
    }
    true
}

/// Regional ES256 grant signing & verification key ring supporting zero-downtime rotation
/// and immediate withdrawal of compromised keys.
#[derive(Clone)]
pub struct GrantKeyRing {
    active: Es256KeyPair,
    verify_keys: Vec<Es256PublicKey>,
}

impl GrantKeyRing {
    pub fn new(active: Es256KeyPair) -> Self {
        let public = active.public_key();
        Self {
            active,
            verify_keys: vec![public],
        }
    }

    pub fn active(&self) -> &Es256KeyPair {
        &self.active
    }

    pub fn verify_keys(&self) -> &[Es256PublicKey] {
        &self.verify_keys
    }

    /// Rotate the active signing key; set `keep_previous = false` for emergency compromise revocation.
    pub fn rotate(&mut self, next: Es256KeyPair, keep_previous: bool) {
        let next_pub = next.public_key();
        if !keep_previous {
            self.verify_keys.clear();
        }
        if !self
            .verify_keys
            .iter()
            .any(|existing| existing.kid() == next_pub.kid())
        {
            self.verify_keys.push(next_pub);
        }
        self.active = next;
    }

    /// Immediately withdraw a retired or compromised `kid` from verification.
    pub fn withdraw_kid(&mut self, kid: &str) {
        self.verify_keys.retain(|key| key.kid() != kid);
    }
}

/// Metadata recorded when a grant is issued so the primary authorizer can locate the exact
/// authorization row under forced RLS without trusting client-supplied storage keys.
#[derive(Clone, Debug)]
pub struct IssuedGrantBinding {
    pub scope: RlsScope,
    pub doc_id: DocumentId,
    pub subject_id: String,
    pub actor_id: ActorId,
    pub upload_id: Option<String>,
    pub staged_part_index: Option<u32>,
    pub target_version: Option<String>,
    pub expires_at: UnixTime,
}

/// Input to primary-locked Phase-1 authorization.
pub struct LockedAuthorizeParams<'a> {
    pub decision_id: &'a str,
    pub region: BlobRegion,
    pub grant_jti: &'a str,
    pub grant_expires_at: UnixTime,
    pub proof_jti: &'a str,
    pub workspace_handle: &'a str,
    pub subject_id: &'a str,
    pub object_version: &'a str,
    pub representation: BlobRepresentation,
    pub method: BlobMethod,
    pub range: ByteInterval,
    pub generation: u64,
    pub epoch: u64,
    pub expected_sha256: Option<&'a str>,
    pub content_sha256: Option<&'a str>,
    pub staged_parts: Option<&'a [StagedPartRef]>,
    pub now: UnixTime,
}

/// Result returned from primary-locked Phase-1 authorization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockedAuthorizeDecision {
    pub scope: RlsScope,
    pub doc_id: DocumentId,
    pub actor_id: ActorId,
    pub storage_key: String,
    pub staged_storage_keys: Option<Vec<String>>,
    pub total_bytes: u64,
    pub expected_sha256: Option<String>,
    pub chunk_sha256: Option<String>,
    pub finalize_expires_at: Option<UnixTime>,
    pub max_bytes: u64,
}

/// Input to primary-locked Phase-2 finalize commit (called ONLY after Worker R2 write confirms).
pub struct LockedCommitParams<'a> {
    pub decision_id: &'a str,
    pub region: BlobRegion,
    pub storage_key: &'a str,
    pub total_bytes: u64,
    pub manifest_sha256: &'a str,
    pub now: UnixTime,
}

/// Result returned from primary-locked Phase-2 finalize commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockedCommitDecision {
    pub scope: RlsScope,
    pub doc_id: DocumentId,
    pub actor_id: ActorId,
    pub object_version: String,
    pub total_bytes: u64,
    pub generation: u64,
    pub epoch: u64,
}

/// A `drive_published_objects` row stamped `pending_delete_at` by Stage-1 orphan GC sweep.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarkedPublishedObject {
    pub scope: RlsScope,
    pub storage_key: String,
    pub pending_delete_at: UnixTime,
}

/// Storage backend for regional Drive blob grants, two-phase finalize, and per-share revocation.
pub trait DriveStore: Send + Sync {
    fn grant_epoch(&self) -> Result<u64, BlobDenyReason>;
    fn rollout_mode(&self) -> Result<RolloutMode, BlobDenyReason>;
    fn issuance_enabled(&self) -> Result<bool, BlobDenyReason>;
    fn is_canary_workspace(&self, workspace_handle: &str) -> bool;
    /// True when this store derives every access row from the Drive ACL resolver and
    /// the share links, the one authority for who may read a document. A link subject
    /// is then served only through a checked link session.
    fn acl_authoritative(&self) -> bool {
        false
    }
    fn read_document_and_grant_rls(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
    ) -> Result<Option<(BlobDocumentRow, AccessGrantRow)>, BlobDenyReason>;
    /// Whether the document takes the gateway's direct upload (`PutPart`,
    /// `FinalizeUpload`). A Standard item does not: its original reaches the document only
    /// through quarantine and a committed Drive version.
    fn accepts_direct_upload(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
    ) -> Result<bool, BlobDenyReason>;
    fn register_issued_grant(
        &self,
        grant_jti: String,
        binding: IssuedGrantBinding,
    ) -> Result<(), BlobDenyReason>;
    fn register_staged_part(&self, part: StagedPartRecord) -> Result<(), BlobDenyReason>;
    fn derive_staged_part_key(
        &self,
        scope: &RlsScope,
        upload_id: &str,
        part_index: u32,
        nonce: &[u8; 16],
    ) -> Result<String, BlobDenyReason>;
    fn authorize_locked(
        &self,
        params: &LockedAuthorizeParams<'_>,
    ) -> Result<LockedAuthorizeDecision, BlobDenyReason>;
    fn commit_finalize_locked(
        &self,
        params: &LockedCommitParams<'_>,
    ) -> Result<LockedCommitDecision, BlobDenyReason>;
    fn revoke_subject_locked(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason>;
    fn reconcile_revocations_and_rotate_epoch(
        &self,
        ledger: &[RevocationLedgerEntry],
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason>;
    /// Delete ONLY uncommitted (`committed == false`) staged parts past `expires_at`.
    fn expire_abandoned_parts(&self, now: UnixTime) -> Vec<String>;
    /// Prune consumed nonces and bindings past `expires_at`.
    fn prune_expired_nonces(&self, now: UnixTime) -> usize;
    /// Stage-1 GC sweep: mark orphaned published R2 keys older than `older_than` (clamped by
    /// `ORPHAN_SWEEP_MIN_GRACE_SECS`) with `pending_delete_at` and return them with their exact
    /// timestamp for server-HMAC'd deletion ticket issuance.
    fn sweep_orphaned_published_objects(
        &self,
        scope: &RlsScope,
        older_than: UnixTime,
        now: UnixTime,
        limit: usize,
    ) -> Result<Vec<MarkedPublishedObject>, BlobDenyReason>;
    /// List candidate `(tenant_id, workspace_id)` scopes with eligible orphan rows so a regional
    /// cron sweep can run each scope inside its own forced-RLS transaction.
    fn list_gc_candidate_scopes(
        &self,
        older_than: UnixTime,
        now: UnixTime,
        limit: usize,
    ) -> Result<Vec<RlsScope>, BlobDenyReason>;
    /// Stage-2 GC confirmation: remove a `pending_delete_at`-marked published object row ONLY
    /// after the Worker confirms the R2 DELETE succeeded AND `pending_delete_at` equals
    /// `expected_pending_delete_at`.
    fn confirm_published_object_deleted(
        &self,
        scope: &RlsScope,
        storage_key: &str,
        expected_pending_delete_at: UnixTime,
        now: UnixTime,
    ) -> Result<bool, BlobDenyReason>;
    fn record_grant_issued(&self);
    fn record_authorize_metric(
        &self,
        allowed: bool,
        reason: BlobDenyReason,
        method: BlobMethod,
        bytes: u64,
        latency_ms: u64,
    );
    fn counters(&self) -> R2CostCounters;
}

type DocKey = (TenantId, WorkspaceId, DocumentId);
type GrantKey = (TenantId, WorkspaceId, DocumentId, String);
type StagedPartKey = (TenantId, WorkspaceId, String, u32);
type PublishedObjectKey = (TenantId, WorkspaceId, StorageMac);
type NonceKey = (&'static str, String);

struct PublishedObjectRecord {
    storage_key: String,
    created_at: UnixTime,
    pending_delete_at: Option<UnixTime>,
}

struct StoreState {
    epoch: u64,
    rollout_mode: RolloutMode,
    issuance_enabled: bool,
    canary_workspaces: HashSet<String>,
    docs: HashMap<DocKey, BlobDocumentRow>,
    access_grants: HashMap<GrantKey, AccessGrantRow>,
    issued_grants: HashMap<String, IssuedGrantBinding>,
    consumed_nonces: HashMap<NonceKey, UnixTime>,
    staged_parts: HashMap<StagedPartKey, StagedPartRecord>,
    pending_finalizes: HashMap<String, PendingFinalizeRecord>,
    published_objects: HashMap<PublishedObjectKey, PublishedObjectRecord>,
    /// Per-tenant append-only hash chains (`UNIQUE (tenant_id, prev_hash)`).
    audit_logs: HashMap<TenantId, Vec<HashChainedAuditEntry>>,
    audit_prev_hashes: HashMap<TenantId, HashSet<String>>,
    audit_write_failing: bool,
    epoch_read_failing: bool,
    counters: R2CostCounters,
    denials_by_reason: BTreeMap<BlobDenyReason, u64>,
}

/// Snapshot of DB rows (deliberately excludes the external WORM revocation ledger!).
#[derive(Clone)]
pub struct InMemoryDbSnapshot {
    docs: HashMap<DocKey, BlobDocumentRow>,
    access_grants: HashMap<GrantKey, AccessGrantRow>,
}

/// Lock-protected in-memory primary store mirroring PostgreSQL forced RLS, per-share
/// `SELECT ... FOR UPDATE`, per-tenant audit chains, and external WORM revocation ledger.
pub struct InMemoryDriveStore {
    region: BlobRegion,
    regional_root: SecretBytes,
    ledger: Arc<dyn RevocationLedgerSink>,
    state: Mutex<StoreState>,
}

impl InMemoryDriveStore {
    /// Starts in safe `RolloutMode::DenyFirst` with `issuance_enabled = false`.
    pub fn new(region: BlobRegion, ledger: Arc<dyn RevocationLedgerSink>) -> Self {
        Self::with_regional_root(region, SecretBytes::from_slice(&[0x42u8; 32]), ledger)
    }

    /// Construct with an explicit regional root secret (`>= 32` bytes) for workspace HMAC derivation.
    pub fn with_regional_root(
        region: BlobRegion,
        regional_root: SecretBytes,
        ledger: Arc<dyn RevocationLedgerSink>,
    ) -> Self {
        Self {
            region,
            regional_root,
            ledger,
            state: Mutex::new(StoreState {
                epoch: 1,
                rollout_mode: RolloutMode::DenyFirst,
                issuance_enabled: false,
                canary_workspaces: HashSet::new(),
                docs: HashMap::new(),
                access_grants: HashMap::new(),
                issued_grants: HashMap::new(),
                consumed_nonces: HashMap::new(),
                staged_parts: HashMap::new(),
                pending_finalizes: HashMap::new(),
                published_objects: HashMap::new(),
                audit_logs: HashMap::new(),
                audit_prev_hashes: HashMap::new(),
                audit_write_failing: false,
                epoch_read_failing: false,
                counters: R2CostCounters::default(),
                denials_by_reason: BTreeMap::new(),
            }),
        }
    }

    pub fn workspace_keys(&self, scope: &RlsScope) -> Result<WorkspaceBlobKeys, BlobDenyReason> {
        WorkspaceBlobKeys::derive_from_regional_root(
            self.region.home_region(),
            scope.tenant_id,
            scope.workspace_id,
            &self.regional_root,
        )
        .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    /// Convenience constructor for active-mode tests with an independent WORM ledger.
    pub fn enabled(region: BlobRegion) -> Self {
        let ledger = Arc::new(ObjectLockedLedgerSink::new(region));
        let store = Self::new(region, ledger);
        store.set_rollout(RolloutMode::Enabled, true);
        store
    }

    pub fn enabled_with_ledger(region: BlobRegion, ledger: Arc<dyn RevocationLedgerSink>) -> Self {
        let store = Self::new(region, ledger);
        store.set_rollout(RolloutMode::Enabled, true);
        store
    }

    fn lock(&self) -> MutexGuard<'_, StoreState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn region(&self) -> BlobRegion {
        self.region
    }

    pub fn ledger(&self) -> &Arc<dyn RevocationLedgerSink> {
        &self.ledger
    }

    pub fn set_rollout(&self, mode: RolloutMode, issuance_enabled: bool) {
        let mut state = self.lock();
        state.rollout_mode = mode;
        state.issuance_enabled = issuance_enabled;
    }

    pub fn add_canary_workspace(&self, workspace_handle: impl Into<String>) {
        self.lock()
            .canary_workspaces
            .insert(workspace_handle.into());
    }

    pub fn upsert_document(&self, doc: BlobDocumentRow) {
        let key = (doc.tenant_id, doc.workspace_id, doc.doc_id);
        self.lock().docs.insert(key, doc);
    }

    pub fn upsert_access_grant(&self, grant: AccessGrantRow) {
        let key = (
            grant.tenant_id,
            grant.workspace_id,
            grant.doc_id,
            grant.subject_id.clone(),
        );
        self.lock().access_grants.insert(key, grant);
    }

    pub fn set_audit_write_failing(&self, failing: bool) {
        self.lock().audit_write_failing = failing;
    }

    pub fn set_epoch_read_failing(&self, failing: bool) {
        self.lock().epoch_read_failing = failing;
    }

    pub fn bump_epoch(&self) -> u64 {
        let mut state = self.lock();
        state.epoch = state.epoch.saturating_add(1);
        state.epoch
    }

    pub fn tenant_audit_log(&self, tenant_id: TenantId) -> Vec<HashChainedAuditEntry> {
        self.lock()
            .audit_logs
            .get(&tenant_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn denials_by_reason(&self) -> BTreeMap<BlobDenyReason, u64> {
        self.lock().denials_by_reason.clone()
    }

    pub fn snapshot_db(&self) -> InMemoryDbSnapshot {
        let state = self.lock();
        InMemoryDbSnapshot {
            docs: state.docs.clone(),
            access_grants: state.access_grants.clone(),
        }
    }

    /// Restore an older DB snapshot — does NOT touch the external WORM revocation ledger!
    pub fn restore_db_snapshot(&self, snapshot: InMemoryDbSnapshot) {
        let mut state = self.lock();
        state.docs = snapshot.docs;
        state.access_grants = snapshot.access_grants;
    }

    fn append_audit(
        state: &mut StoreState,
        scope: &RlsScope,
        doc_id: DocumentId,
        actor_id: ActorId,
        event: &str,
        generation: u64,
        now: UnixTime,
    ) -> Result<(), BlobDenyReason> {
        if state.audit_write_failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        let chain = state.audit_logs.entry(scope.tenant_id).or_default();
        let prev_set = state.audit_prev_hashes.entry(scope.tenant_id).or_default();
        let seq = (chain.len() as u64) + 1;
        let prev_hash = chain.last().map_or_else(
            || String::from(GENESIS_AUDIT_HASH),
            |e| e.entry_hash.clone(),
        );
        if !prev_set.insert(prev_hash.clone()) {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        let mut entry = HashChainedAuditEntry {
            seq,
            timestamp: now,
            region: scope.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            actor_id,
            event: event.to_owned(),
            generation,
            epoch: state.epoch,
            prev_hash,
            entry_hash: String::new(),
        };
        entry.entry_hash = compute_audit_hash(&entry);
        chain.push(entry);
        Ok(())
    }
}

impl DriveStore for InMemoryDriveStore {
    fn grant_epoch(&self) -> Result<u64, BlobDenyReason> {
        let state = self.lock();
        if state.epoch_read_failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        Ok(state.epoch)
    }

    fn rollout_mode(&self) -> Result<RolloutMode, BlobDenyReason> {
        let state = self.lock();
        if state.epoch_read_failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        Ok(state.rollout_mode)
    }

    fn issuance_enabled(&self) -> Result<bool, BlobDenyReason> {
        let state = self.lock();
        if state.epoch_read_failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        Ok(state.issuance_enabled)
    }

    fn is_canary_workspace(&self, workspace_handle: &str) -> bool {
        self.lock().canary_workspaces.contains(workspace_handle)
    }

    fn accepts_direct_upload(
        &self,
        _scope: &RlsScope,
        _doc_id: DocumentId,
    ) -> Result<bool, BlobDenyReason> {
        // The in-memory store keeps no Drive items and so no encryption modes: every
        // document stands for a Vault item. The PostgreSQL store reads the item's mode.
        Ok(true)
    }

    fn read_document_and_grant_rls(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
    ) -> Result<Option<(BlobDocumentRow, AccessGrantRow)>, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let state = self.lock();
        let Some(doc) = state
            .docs
            .get(&(scope.tenant_id, scope.workspace_id, doc_id))
            .filter(|d| {
                d.tenant_id == scope.tenant_id
                    && d.workspace_id == scope.workspace_id
                    && d.home_region == scope.region
            })
            .cloned()
        else {
            return Ok(None);
        };
        let Some(grant) = state
            .access_grants
            .get(&(
                scope.tenant_id,
                scope.workspace_id,
                doc_id,
                subject_id.to_owned(),
            ))
            .cloned()
        else {
            return Ok(None);
        };
        Ok(Some((doc, grant)))
    }

    fn register_issued_grant(
        &self,
        grant_jti: String,
        binding: IssuedGrantBinding,
    ) -> Result<(), BlobDenyReason> {
        self.lock().issued_grants.insert(grant_jti, binding);
        Ok(())
    }

    fn register_staged_part(&self, part: StagedPartRecord) -> Result<(), BlobDenyReason> {
        let key = (
            part.tenant_id,
            part.workspace_id,
            part.upload_id.clone(),
            part.part_index,
        );
        self.lock().staged_parts.insert(key, part);
        Ok(())
    }

    fn derive_staged_part_key(
        &self,
        scope: &RlsScope,
        upload_id: &str,
        part_index: u32,
        nonce: &[u8; 16],
    ) -> Result<String, BlobDenyReason> {
        let ws_keys = self.workspace_keys(scope)?;
        crypto_derive_staged_part_key(&ws_keys, self.region, upload_id, part_index, nonce)
            .map_err(|_| BlobDenyReason::AuthorityUnavailable)
    }

    fn authorize_locked(
        &self,
        params: &LockedAuthorizeParams<'_>,
    ) -> Result<LockedAuthorizeDecision, BlobDenyReason> {
        if params.region != self.region {
            return Err(BlobDenyReason::WrongRegion);
        }
        let mut state = self.lock();

        match state.rollout_mode {
            RolloutMode::DenyFirst => return Err(BlobDenyReason::RolloutClosed),
            RolloutMode::Canary => {
                if !state.canary_workspaces.contains(params.workspace_handle) {
                    return Err(BlobDenyReason::RolloutClosed);
                }
            }
            RolloutMode::Enabled => {}
        }

        if params.epoch != state.epoch {
            return Err(BlobDenyReason::EpochMismatch);
        }

        let proof_key = ("proof", params.proof_jti.to_owned());
        let grant_key = ("grant", params.grant_jti.to_owned());
        if state.consumed_nonces.contains_key(&proof_key)
            || state.consumed_nonces.contains_key(&grant_key)
        {
            return Err(BlobDenyReason::ReplayedNonce);
        }

        let binding = state
            .issued_grants
            .get(params.grant_jti)
            .cloned()
            .ok_or(BlobDenyReason::InvalidGrant)?;
        if binding.scope.region != self.region.home_region()
            || binding.subject_id != params.subject_id
        {
            return Err(BlobDenyReason::ResidencyViolation);
        }

        let doc_key = (
            binding.scope.tenant_id,
            binding.scope.workspace_id,
            binding.doc_id,
        );
        let doc = state
            .docs
            .get(&doc_key)
            .cloned()
            .ok_or(BlobDenyReason::AccessDenied)?;

        if doc.tenant_id != binding.scope.tenant_id
            || doc.workspace_id != binding.scope.workspace_id
            || doc.home_region != self.region.home_region()
            || workspace_handle_for(doc.workspace_id) != params.workspace_handle
        {
            return Err(BlobDenyReason::AccessDenied);
        }

        let access_key = (
            binding.scope.tenant_id,
            binding.scope.workspace_id,
            binding.doc_id,
            binding.subject_id.clone(),
        );
        let access = state
            .access_grants
            .get(&access_key)
            .cloned()
            .ok_or(BlobDenyReason::AccessDenied)?;

        if access.actor_id != binding.actor_id {
            return Err(BlobDenyReason::AccessDenied);
        }
        if access.revoked || access.generation != params.generation {
            return Err(BlobDenyReason::Revoked);
        }
        if access
            .share_expires_at
            .is_some_and(|exp| params.now.secs() > exp.secs())
        {
            return Err(BlobDenyReason::Revoked);
        }
        if !params
            .representation
            .is_allowed_for(access.role, access.view_only, params.method)
        {
            return Err(
                if params.representation == BlobRepresentation::CiphertextChunk {
                    BlobDenyReason::ViewerSourceForbidden
                } else {
                    BlobDenyReason::AccessDenied
                },
            );
        }

        match params.method {
            BlobMethod::Get | BlobMethod::Head => {
                if doc.object_version != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                let (storage_mac, total_bytes) = match params.representation {
                    BlobRepresentation::CiphertextChunk => (doc.storage_mac, doc.total_bytes),
                    BlobRepresentation::WatermarkedTile => (
                        doc.watermarked_tile_storage_mac
                            .ok_or(BlobDenyReason::AccessDenied)?,
                        doc.watermarked_tile_bytes
                            .ok_or(BlobDenyReason::AccessDenied)?,
                    ),
                    BlobRepresentation::StagedPart => return Err(BlobDenyReason::AccessDenied),
                };
                if total_bytes == 0
                    || total_bytes > MAX_BLOB_OBJECT_BYTES
                    || params.range.end_inclusive >= total_bytes
                {
                    return Err(BlobDenyReason::RangeMismatch);
                }
                let storage_key = workspace_blob_object_key(doc.workspace_id, &storage_mac);

                state
                    .consumed_nonces
                    .insert(proof_key, params.grant_expires_at);
                state
                    .consumed_nonces
                    .insert(grant_key, params.grant_expires_at);

                Ok(LockedAuthorizeDecision {
                    scope: binding.scope,
                    doc_id: binding.doc_id,
                    actor_id: binding.actor_id,
                    storage_key,
                    staged_storage_keys: None,
                    total_bytes,
                    expected_sha256: None,
                    chunk_sha256: None,
                    finalize_expires_at: None,
                    max_bytes: params.range.len(),
                })
            }
            BlobMethod::PutPart => {
                let upload_id = binding
                    .upload_id
                    .as_deref()
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                let part_index = binding
                    .staged_part_index
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                if part_index >= MAX_STAGED_PARTS
                    || params.range.end_inclusive >= MAX_BLOB_OBJECT_BYTES
                {
                    return Err(BlobDenyReason::OversizedBody);
                }
                let part_key = (
                    binding.scope.tenant_id,
                    binding.scope.workspace_id,
                    upload_id.to_owned(),
                    part_index,
                );
                let part = state
                    .staged_parts
                    .get_mut(&part_key)
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                if part.doc_id != binding.doc_id || part.target_version != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                if part.committed || params.now.secs() > part.expires_at.secs() {
                    return Err(BlobDenyReason::ExpiredGrant);
                }
                if part.range != params.range {
                    return Err(BlobDenyReason::RangeMismatch);
                }
                if params.expected_sha256 != Some(part.expected_sha256.as_str()) {
                    return Err(BlobDenyReason::DigestMismatch);
                }
                if params
                    .content_sha256
                    .is_some_and(|actual| actual != part.expected_sha256)
                {
                    return Err(BlobDenyReason::DigestMismatch);
                }
                part.uploaded = true;
                let storage_key = part.storage_key.clone();
                let expected_sha256 = part.expected_sha256.clone();
                let size_bytes = part.size_bytes;

                state
                    .consumed_nonces
                    .insert(proof_key, params.grant_expires_at);
                state
                    .consumed_nonces
                    .insert(grant_key, params.grant_expires_at);

                Ok(LockedAuthorizeDecision {
                    scope: binding.scope,
                    doc_id: binding.doc_id,
                    actor_id: binding.actor_id,
                    storage_key,
                    staged_storage_keys: None,
                    total_bytes: size_bytes,
                    expected_sha256: Some(expected_sha256),
                    chunk_sha256: None,
                    finalize_expires_at: None,
                    max_bytes: size_bytes,
                })
            }
            BlobMethod::FinalizeUpload => {
                // Phase 1 (Prepare): verify part ownership (`doc_id` + `target_version`) and
                // server-computed manifest digest chain. Do NOT move the live document pointer
                // until Phase 2 (`commit_finalize_locked`) confirms storage write!
                let upload_id = binding
                    .upload_id
                    .as_deref()
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                let target_version = binding
                    .target_version
                    .as_deref()
                    .ok_or(BlobDenyReason::InvalidGrant)?;
                if target_version != params.object_version {
                    return Err(BlobDenyReason::VersionMismatch);
                }
                let requested_parts = params.staged_parts.ok_or(BlobDenyReason::InvalidGrant)?;
                if requested_parts.is_empty() {
                    return Err(BlobDenyReason::InvalidGrant);
                }
                if requested_parts.len() > MAX_STAGED_PARTS as usize {
                    return Err(BlobDenyReason::OversizedBody);
                }

                let mut staged_keys = Vec::with_capacity(requested_parts.len());
                let mut expected_offset: u64 = 0;
                for (expected_idx, part_ref) in requested_parts.iter().enumerate() {
                    if part_ref.part_index >= MAX_STAGED_PARTS {
                        return Err(BlobDenyReason::OversizedBody);
                    }
                    if part_ref.part_index != expected_idx as u32 {
                        return Err(BlobDenyReason::RangeMismatch);
                    }
                    let key = (
                        binding.scope.tenant_id,
                        binding.scope.workspace_id,
                        upload_id.to_owned(),
                        part_ref.part_index,
                    );
                    let staged = state
                        .staged_parts
                        .get(&key)
                        .ok_or(BlobDenyReason::InvalidGrant)?;
                    // Strict cross-document & cross-version ownership checks.
                    if staged.doc_id != binding.doc_id || staged.target_version != target_version {
                        return Err(BlobDenyReason::VersionMismatch);
                    }
                    if !staged.uploaded
                        || staged.committed
                        || params.now.secs() > staged.expires_at.secs()
                    {
                        return Err(BlobDenyReason::InvalidGrant);
                    }
                    if staged.range != part_ref.range
                        || staged.expected_sha256 != part_ref.sha256
                        || staged.range.start != expected_offset
                    {
                        return Err(BlobDenyReason::DigestMismatch);
                    }
                    expected_offset = staged
                        .range
                        .end_inclusive
                        .checked_add(1)
                        .ok_or(BlobDenyReason::OversizedBody)?;
                    if expected_offset > MAX_BLOB_OBJECT_BYTES {
                        return Err(BlobDenyReason::OversizedBody);
                    }
                    staged_keys.push(staged.storage_key.clone());
                }

                // Server computes the deterministic digest chain over verified staged parts and
                // requires the signed grant's `expected_sha256` to match it.
                let server_manifest_sha256 = compute_parts_manifest_sha256(requested_parts);
                if params.expected_sha256 != Some(server_manifest_sha256.as_str()) {
                    return Err(BlobDenyReason::DigestMismatch);
                }

                let ws_keys = self.workspace_keys(&binding.scope)?;
                let published_blob_id = ws_keys
                    .compute_blob_id(BlobPurpose::Original, server_manifest_sha256.as_bytes());
                let published_storage_mac =
                    ws_keys.compute_storage_mac(server_manifest_sha256.as_bytes());
                let published_key = ws_keys.storage_object_key(&published_storage_mac);

                let expected_epoch = state.epoch;
                let finalize_expires_at = params
                    .now
                    .plus(pending_finalize_ttl_secs(requested_parts.len()));
                let pub_key = (
                    binding.scope.tenant_id,
                    binding.scope.workspace_id,
                    published_storage_mac,
                );
                if let Some(existing) = state.published_objects.get(&pub_key) {
                    if existing.pending_delete_at.is_some() {
                        return Err(BlobDenyReason::StorageUnavailable);
                    }
                } else {
                    state.published_objects.insert(
                        pub_key,
                        PublishedObjectRecord {
                            storage_key: published_key.clone(),
                            created_at: params.now,
                            pending_delete_at: None,
                        },
                    );
                }
                state.pending_finalizes.insert(
                    params.decision_id.to_owned(),
                    PendingFinalizeRecord {
                        decision_id: params.decision_id.to_owned(),
                        scope: binding.scope,
                        doc_id: binding.doc_id,
                        subject_id: binding.subject_id.clone(),
                        actor_id: binding.actor_id,
                        upload_id: upload_id.to_owned(),
                        target_version: target_version.to_owned(),
                        manifest_sha256: server_manifest_sha256.clone(),
                        blob_id: published_blob_id,
                        storage_mac: published_storage_mac,
                        published_key: published_key.clone(),
                        total_bytes: expected_offset,
                        expected_generation: access.generation,
                        expected_epoch,
                        expires_at: finalize_expires_at,
                    },
                );

                state
                    .consumed_nonces
                    .insert(proof_key, params.grant_expires_at);
                state
                    .consumed_nonces
                    .insert(grant_key, params.grant_expires_at);

                Ok(LockedAuthorizeDecision {
                    scope: binding.scope,
                    doc_id: binding.doc_id,
                    actor_id: binding.actor_id,
                    storage_key: published_key,
                    staged_storage_keys: Some(staged_keys),
                    total_bytes: expected_offset,
                    expected_sha256: Some(server_manifest_sha256),
                    chunk_sha256: None,
                    finalize_expires_at: Some(finalize_expires_at),
                    max_bytes: expected_offset,
                })
            }
        }
    }

    fn commit_finalize_locked(
        &self,
        params: &LockedCommitParams<'_>,
    ) -> Result<LockedCommitDecision, BlobDenyReason> {
        if params.region != self.region {
            return Err(BlobDenyReason::WrongRegion);
        }
        let mut state = self.lock();
        let pending = state
            .pending_finalizes
            .remove(params.decision_id)
            .ok_or(BlobDenyReason::InvalidGrant)?;
        if params.now.secs() > pending.expires_at.secs() {
            return Err(BlobDenyReason::ExpiredGrant);
        }
        if state.epoch != pending.expected_epoch {
            return Err(BlobDenyReason::EpochMismatch);
        }
        if pending.published_key != params.storage_key
            || pending.total_bytes != params.total_bytes
            || pending.manifest_sha256 != params.manifest_sha256
        {
            return Err(BlobDenyReason::DigestMismatch);
        }

        // Re-lock and recheck access grant (if revoked during R2 assembly, deny commit!).
        let access_key = (
            pending.scope.tenant_id,
            pending.scope.workspace_id,
            pending.doc_id,
            pending.subject_id.clone(),
        );
        let access = state
            .access_grants
            .get(&access_key)
            .cloned()
            .ok_or(BlobDenyReason::AccessDenied)?;
        if access.revoked || access.generation != pending.expected_generation {
            return Err(BlobDenyReason::Revoked);
        }
        if access
            .share_expires_at
            .is_some_and(|exp| params.now.secs() > exp.secs())
        {
            return Err(BlobDenyReason::Revoked);
        }

        // Durable per-tenant hash-chained audit MUST succeed before flipping live version!
        Self::append_audit(
            &mut state,
            &pending.scope,
            pending.doc_id,
            pending.actor_id,
            "drive.blob_finalize",
            access.generation,
            params.now,
        )?;

        // Mark staged parts committed so `expire_abandoned_parts` never treats them as abandoned.
        for part in state.staged_parts.values_mut() {
            if part.tenant_id == pending.scope.tenant_id
                && part.workspace_id == pending.scope.workspace_id
                && part.upload_id == pending.upload_id
                && part.doc_id == pending.doc_id
                && part.target_version == pending.target_version
            {
                part.committed = true;
            }
        }

        // Flip live document version pointer ONLY AFTER R2 storage confirmed write.
        let doc_key = (
            pending.scope.tenant_id,
            pending.scope.workspace_id,
            pending.doc_id,
        );
        if let Some(doc) = state.docs.get_mut(&doc_key) {
            doc.object_version = pending.target_version.clone();
            doc.blob_id = pending.blob_id;
            doc.storage_mac = pending.storage_mac;
            doc.total_bytes = pending.total_bytes;
        } else {
            return Err(BlobDenyReason::AccessDenied);
        }

        Ok(LockedCommitDecision {
            scope: pending.scope,
            doc_id: pending.doc_id,
            actor_id: pending.actor_id,
            object_version: pending.target_version,
            total_bytes: pending.total_bytes,
            generation: access.generation,
            epoch: state.epoch,
        })
    }

    fn revoke_subject_locked(
        &self,
        scope: &RlsScope,
        doc_id: DocumentId,
        subject_id: &str,
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut state = self.lock();
        let grant_key = (
            scope.tenant_id,
            scope.workspace_id,
            doc_id,
            subject_id.to_owned(),
        );
        let next_gen = {
            let row = state
                .access_grants
                .get(&grant_key)
                .ok_or(BlobDenyReason::AccessDenied)?;
            row.generation.saturating_add(1)
        };

        // 1. Write to external object-locked regional WORM ledger FIRST (survives DB restore!).
        self.ledger.append_locked(&RevocationLedgerEntry {
            // This store keeps no database to restore: any distinct id will do.
            entry_id: Uuid::from_u128((u128::from(now.secs()) << 64) | u128::from(next_gen)),
            region: self.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            subject_id: subject_id.to_owned(),
            min_generation: next_gen,
            revoked_at: now,
            acl: None,
            items: Vec::new(),
        })?;

        // 2. Write immutable per-tenant hash-chained audit record (fail closed on failure).
        Self::append_audit(
            &mut state,
            scope,
            doc_id,
            actor_id,
            "drive.blob_revoke",
            next_gen,
            now,
        )?;

        // 3. Atomically bump ONLY this subject's generation and mark it revoked.
        if let Some(row) = state.access_grants.get_mut(&grant_key) {
            row.generation = next_gen;
            row.revoked = true;
        }
        Ok(next_gen)
    }

    fn reconcile_revocations_and_rotate_epoch(
        &self,
        ledger: &[RevocationLedgerEntry],
        actor_id: ActorId,
        now: UnixTime,
    ) -> Result<u64, BlobDenyReason> {
        let mut state = self.lock();
        if state.audit_write_failing {
            return Err(BlobDenyReason::AuthorityUnavailable);
        }
        let next_epoch = state.epoch.saturating_add(1);
        state.epoch = next_epoch;

        for entry in ledger {
            if entry.region != self.region {
                return Err(BlobDenyReason::ResidencyViolation);
            }
            let grant_key = (
                entry.tenant_id,
                entry.workspace_id,
                entry.doc_id,
                entry.subject_id.clone(),
            );
            if let Some(row) = state.access_grants.get_mut(&grant_key) {
                row.revoked = true;
                if row.generation < entry.min_generation {
                    row.generation = entry.min_generation;
                }
            }
            let scope = RlsScope {
                tenant_id: entry.tenant_id,
                workspace_id: entry.workspace_id,
                region: self.region.home_region(),
            };
            Self::append_audit(
                &mut state,
                &scope,
                entry.doc_id,
                actor_id,
                "drive.epoch_reconcile",
                entry.min_generation,
                now,
            )?;
        }
        Ok(next_epoch)
    }

    fn expire_abandoned_parts(&self, now: UnixTime) -> Vec<String> {
        let mut state = self.lock();
        let mut expired_keys = Vec::new();
        state.staged_parts.retain(|_, part| {
            // Committed parts are NEVER expired as abandoned.
            if !part.committed && now.secs() > part.expires_at.secs() {
                expired_keys.push(part.storage_key.clone());
                false
            } else {
                true
            }
        });
        expired_keys
    }

    fn prune_expired_nonces(&self, now: UnixTime) -> usize {
        let mut state = self.lock();
        let before = state.consumed_nonces.len();
        state
            .consumed_nonces
            .retain(|_, expires_at| now.secs() <= expires_at.secs());
        state
            .issued_grants
            .retain(|_, binding| now.secs() <= binding.expires_at.secs());
        state
            .pending_finalizes
            .retain(|_, pending| now.secs() <= pending.expires_at.secs());
        before.saturating_sub(state.consumed_nonces.len())
    }

    fn sweep_orphaned_published_objects(
        &self,
        scope: &RlsScope,
        older_than: UnixTime,
        now: UnixTime,
        limit: usize,
    ) -> Result<Vec<MarkedPublishedObject>, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let min_cutoff = now.secs().saturating_sub(ORPHAN_SWEEP_MIN_GRACE_SECS);
        let cutoff = older_than.secs().min(min_cutoff);
        let cap = limit.clamp(1, 1000);
        let mut state = self.lock();
        let mut live_macs: HashSet<StorageMac> = HashSet::new();
        for doc in state.docs.values() {
            if doc.tenant_id == scope.tenant_id && doc.workspace_id == scope.workspace_id {
                live_macs.insert(doc.storage_mac);
                if let Some(tile_mac) = doc.watermarked_tile_storage_mac {
                    live_macs.insert(tile_mac);
                }
            }
        }
        for pending in state.pending_finalizes.values() {
            if pending.scope.tenant_id == scope.tenant_id
                && pending.scope.workspace_id == scope.workspace_id
                && pending.expires_at.secs() >= now.secs()
            {
                live_macs.insert(pending.storage_mac);
            }
        }
        let mut candidates: Vec<(PublishedObjectKey, u64)> = state
            .published_objects
            .iter()
            .filter(|((t, w, mac), rec)| {
                *t == scope.tenant_id
                    && *w == scope.workspace_id
                    && rec.created_at.secs() < cutoff
                    && rec.pending_delete_at.is_none_or(|ts| ts.secs() < cutoff)
                    && !live_macs.contains(mac)
            })
            .map(|(k, rec)| {
                let eff_ts = rec
                    .created_at
                    .secs()
                    .max(rec.pending_delete_at.map_or(0, |ts| ts.secs()));
                (*k, eff_ts)
            })
            .collect();
        candidates.sort_by_key(|((_, _, mac), ts)| (*ts, *mac.as_bytes()));
        candidates.truncate(cap);
        let mut marked = Vec::with_capacity(candidates.len());
        for (key, _) in candidates {
            if let Some(rec) = state.published_objects.get_mut(&key) {
                rec.pending_delete_at = Some(now);
                marked.push(MarkedPublishedObject {
                    scope: *scope,
                    storage_key: rec.storage_key.clone(),
                    pending_delete_at: now,
                });
            }
        }
        Ok(marked)
    }

    fn list_gc_candidate_scopes(
        &self,
        older_than: UnixTime,
        now: UnixTime,
        limit: usize,
    ) -> Result<Vec<RlsScope>, BlobDenyReason> {
        let min_cutoff = now.secs().saturating_sub(ORPHAN_SWEEP_MIN_GRACE_SECS);
        let cutoff = older_than.secs().min(min_cutoff);
        let cap = limit.clamp(1, 100);
        let state = self.lock();
        let mut live_keys: HashSet<(TenantId, WorkspaceId, StorageMac)> = HashSet::new();
        for doc in state.docs.values() {
            live_keys.insert((doc.tenant_id, doc.workspace_id, doc.storage_mac));
            if let Some(tile_mac) = doc.watermarked_tile_storage_mac {
                live_keys.insert((doc.tenant_id, doc.workspace_id, tile_mac));
            }
        }
        for pending in state.pending_finalizes.values() {
            if pending.expires_at.secs() >= now.secs() {
                live_keys.insert((
                    pending.scope.tenant_id,
                    pending.scope.workspace_id,
                    pending.storage_mac,
                ));
            }
        }
        // Apply identical NOT EXISTS checks as the sweep and order by
        // `min(GREATEST(created_at, COALESCE(pending_delete_at, -infinity))) ASC` so a stuck
        // scope whose confirms fail rotates behind newer untouched scopes instead of starving them.
        let mut min_eff_ts_by_scope: HashMap<(TenantId, WorkspaceId), u64> = HashMap::new();
        for ((t, w, mac), rec) in &state.published_objects {
            if rec.created_at.secs() < cutoff
                && rec.pending_delete_at.is_none_or(|ts| ts.secs() < cutoff)
                && !live_keys.contains(&(*t, *w, *mac))
            {
                let eff_ts = rec
                    .created_at
                    .secs()
                    .max(rec.pending_delete_at.map_or(0, |ts| ts.secs()));
                min_eff_ts_by_scope
                    .entry((*t, *w))
                    .and_modify(|cur| *cur = (*cur).min(eff_ts))
                    .or_insert(eff_ts);
            }
        }
        let mut ordered: Vec<((TenantId, WorkspaceId), u64)> =
            min_eff_ts_by_scope.into_iter().collect();
        ordered.sort_by_key(|((t, w), ts)| (*ts, t.0, w.0));
        ordered.truncate(cap);
        Ok(ordered
            .into_iter()
            .map(|((t, w), _)| RlsScope {
                tenant_id: t,
                workspace_id: w,
                region: self.region.home_region(),
            })
            .collect())
    }

    fn confirm_published_object_deleted(
        &self,
        scope: &RlsScope,
        storage_key: &str,
        expected_pending_delete_at: UnixTime,
        now: UnixTime,
    ) -> Result<bool, BlobDenyReason> {
        if scope.region != self.region.home_region() {
            return Err(BlobDenyReason::ResidencyViolation);
        }
        let mut state = self.lock();
        let mut live_macs: HashSet<StorageMac> = HashSet::new();
        for doc in state.docs.values() {
            if doc.tenant_id == scope.tenant_id && doc.workspace_id == scope.workspace_id {
                live_macs.insert(doc.storage_mac);
                if let Some(tile_mac) = doc.watermarked_tile_storage_mac {
                    live_macs.insert(tile_mac);
                }
            }
        }
        for pending in state.pending_finalizes.values() {
            if pending.scope.tenant_id == scope.tenant_id
                && pending.scope.workspace_id == scope.workspace_id
                && pending.expires_at.secs() >= now.secs()
            {
                live_macs.insert(pending.storage_mac);
            }
        }
        let target_key = state
            .published_objects
            .iter()
            .find(|((t, w, mac), rec)| {
                *t == scope.tenant_id
                    && *w == scope.workspace_id
                    && rec.storage_key == storage_key
                    && rec.pending_delete_at == Some(expected_pending_delete_at)
                    && !live_macs.contains(mac)
            })
            .map(|(k, _)| *k);
        if let Some(key) = target_key {
            state.published_objects.remove(&key);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn record_grant_issued(&self) {
        self.lock().counters.grants_issued += 1;
    }

    fn record_authorize_metric(
        &self,
        allowed: bool,
        reason: BlobDenyReason,
        method: BlobMethod,
        bytes: u64,
        latency_ms: u64,
    ) {
        let mut state = self.lock();
        state.counters.origin_control_calls += 1;
        state.counters.total_decision_latency_ms = state
            .counters
            .total_decision_latency_ms
            .saturating_add(latency_ms);
        if allowed {
            state.counters.authorize_allowed += 1;
            state.counters.chunks_transferred += 1;
            state.counters.bytes_transferred =
                state.counters.bytes_transferred.saturating_add(bytes);
            if method.is_write() {
                state.counters.r2_class_a_ops += 1;
            } else {
                state.counters.r2_class_b_ops += 1;
            }
        } else {
            state.counters.authorize_denied += 1;
            *state.denials_by_reason.entry(reason).or_insert(0) += 1;
        }
    }

    fn counters(&self) -> R2CostCounters {
        self.lock().counters.clone()
    }
}
