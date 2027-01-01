//! Regional Maktab Drive services (S06-01): PostgreSQL schema, forced RLS, closure table,
//! 30-day Trash with retention holds, workspace quota reservations and workspace-HMAC MKS1 blobs.
//!
//! S06-02 adds the single authority for effective permissions ([`acl`]), direct invitations
//! ([`invites`]), share links ([`links`]), the regional `/s/:token` gateway
//! ([`share_gateway`])
//! and watermarked tiles for tiles-only sessions ([`tiles`]).
//!
//! All mutating operations serialize under a short regional transaction locked workspace-first,
//! then affected items in sorted UUID order, and re-check authorization under lock.
//! Diagnostics emit structured `tracing` events (`tree.move`, `quota.reserve`, `blob.finalize`,
//! `trash.purge`, `acl.resolve`, `invite.accept`, `link.redeem`, `gateway.check`) carrying
//! only opaque IDs and allowlisted scalar/code fields.

pub mod acl;
pub mod blobs;
#[cfg(not(target_arch = "wasm32"))]
pub mod comments;
#[cfg(not(target_arch = "wasm32"))]
pub mod exports;
pub mod gateway;
#[cfg(not(target_arch = "wasm32"))]
pub mod history;
pub mod http;
pub mod indexer;
pub mod invites;
pub mod links;
pub mod native_review;
#[cfg(not(target_arch = "wasm32"))]
pub mod pg;
pub mod quota;
pub mod search;
pub mod share_blob;
pub mod share_gateway;
#[cfg(not(target_arch = "wasm32"))]
pub mod sharing;
pub mod template_sanitize;
mod template_seed;
pub mod templates;
pub mod tiles;
pub mod trash;
pub mod tree;
/// HTTP adapter of the S04-04 object and version storage API.
pub mod version_api;
/// S04-04 object creation and immutable-mode version storage.
pub mod versions;

use core::fmt;
use maktab_crypto::{Mac32, SecretBytes};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    AccessBoundary, AclEpoch, BlobId, BlobPurpose, BlobState, Deadline, DekId, DocEpoch,
    DriveApiError, DriveErrorCode, DriveItemSummary, DriveScope, EventId, HoldResult, ItemId,
    ItemKind, ObjectId, Revision, StorageMac, TemplateRefusal, UploadState, VersionId, VersionKind,
};
use maktab_protocol::{ActorId, OperationId, TenantId, WorkspaceId};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// Service-role selector for scoped PostgreSQL transactions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveDbRole {
    /// Runtime application role (`maktab_drive_app`): column-scoped UPDATE only; no
    /// `quota_bytes`/`legal_hold` writes, no `drive_items`/`versions` DELETE, no `versions` UPDATE.
    App,
    /// Purge and GC sweeper role (`maktab_drive_purge`): may DELETE expired items and versions,
    /// still granted NO `versions` UPDATE and no `quota_bytes`/`legal_hold`/`trashed_at` writes.
    Purge,
    /// Admin/compliance role (`maktab_drive_admin`): scoped exclusively to `workspaces.quota_bytes`
    /// and `drive_items.legal_hold` administration.
    Admin,
    /// Regional checkpoint signer (`maktab_audit_signer`): reads the audit chains of its
    /// region and records signed checkpoints. It has no right on any Drive table.
    AuditSigner,
    /// Scanner worker (`maktab_scanner`): leases a quarantined upload, records its verdict,
    /// rejects it or publishes it, through the restricted functions of
    /// `0606_quarantine_audit.sql` only. It has no right on any table.
    Scanner,
}

impl DriveDbRole {
    pub const fn pg_role_name(self) -> &'static str {
        match self {
            Self::App => "maktab_drive_app",
            Self::Purge => "maktab_drive_purge",
            Self::Admin => "maktab_drive_admin",
            Self::AuditSigner => "maktab_audit_signer",
            Self::Scanner => "maktab_scanner",
        }
    }
}

/// Drive domain error carrying only a stable error code and optional retry hint.
/// Never carries filenames, SQL errors, digests, keys or user content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DriveError {
    pub code: DriveErrorCode,
    pub retry_after_secs: Option<u64>,
    /// Why a file could not become a template: said to the person in both languages.
    pub refusal: Option<TemplateRefusal>,
    pub limit: Option<u64>,
}

/// How long a caller waits before retrying in a workspace whose restore reconcile is
/// pending.
pub const RESTORE_PENDING_RETRY_SECS: u64 = 30;

impl DriveError {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn file_limit(limit: u64) -> Self {
        Self {
            limit: Some(limit),
            ..Self::new(DriveErrorCode::PayloadTooLarge)
        }
    }
    pub const fn new(code: DriveErrorCode) -> Self {
        Self {
            code,
            retry_after_secs: None,
            limit: None,
            refusal: None,
        }
    }

    /// A file that cannot become a template, and why.
    pub const fn refused(reason: TemplateRefusal) -> Self {
        Self {
            code: DriveErrorCode::InvalidInput,
            retry_after_secs: None,
            limit: None,
            refusal: Some(reason),
        }
    }

    pub const fn rate_limited(retry_after_secs: u64) -> Self {
        Self {
            code: DriveErrorCode::RateLimited,
            retry_after_secs: Some(retry_after_secs),
            limit: None,
            refusal: None,
        }
    }

    /// The workspace's database was restored and the restore reconcile has not finished
    /// (`workspaces.reconcile_pending`): every access decision and every access change
    /// in it is refused until it has. Retryable.
    pub const fn restore_pending() -> Self {
        Self {
            code: DriveErrorCode::Unavailable,
            retry_after_secs: Some(RESTORE_PENDING_RETRY_SECS),
            limit: None,
            refusal: None,
        }
    }

    pub const fn http_status(self) -> u16 {
        self.code.http_status()
    }

    pub fn to_api_error(self) -> DriveApiError {
        let mut error = self.code.to_api_error(self.retry_after_secs);
        if let Some(limit) = self.limit {
            use maktab_protocol::shared_document::SharingError;
            error.limit = Some(limit);
            (error.message_en, error.message_ar) = if self.code == DriveErrorCode::QuotaExceeded {
                SharingError::Documents(limit)
            } else {
                SharingError::FileBytes(limit)
            }
            .messages();
        }
        if let Some(reason) = self.refusal {
            error.message_ar = String::from(reason.message_ar());
            error.message_en = String::from(reason.message_en());
            error.reason = Some(reason);
        }
        error
    }
}

impl From<DriveErrorCode> for DriveError {
    fn from(code: DriveErrorCode) -> Self {
        Self::new(code)
    }
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_str())
    }
}

impl std::error::Error for DriveError {}

/// Row representation of `workspaces`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceRow {
    pub scope: DriveScope,
    pub acl_epoch: AclEpoch,
    pub quota_bytes: i64,
    pub used_bytes: i64,
    pub reserved_bytes: i64,
    /// Organization ceiling (`workspaces.ceiling_bits`) intersected with every role.
    pub ceiling: maktab_protocol::acl::Permissions,
    /// `workspaces.restore_generation`: new after every restore reconcile, which may wind
    /// `acl_epoch` back to a value a running server has seen. Never repeats.
    pub restore_generation: uuid::Uuid,
}

/// Row representation of `drive_items`.
#[derive(Clone, Eq, PartialEq)]
pub struct DriveItemRow {
    pub item_id: ItemId,
    pub parent_id: Option<ItemId>,
    pub kind: ItemKind,
    pub name: String,
    pub owner_id: ActorId,
    pub boundary: AccessBoundary,
    pub vault: bool,
    pub head_id: Option<VersionId>,
    pub doc_epoch: DocEpoch,
    pub revision: Revision,
    pub trashed_at: Option<UnixTime>,
    pub purge_after: Option<Deadline>,
    pub legal_hold: bool,
}

impl DriveItemRow {
    pub fn to_summary(&self) -> DriveItemSummary {
        DriveItemSummary {
            item_id: self.item_id,
            parent_id: self.parent_id,
            kind: self.kind,
            name: self.name.clone(),
            owner_id: self.owner_id,
            boundary: self.boundary,
            vault: self.vault,
            head_id: self.head_id,
            doc_epoch: self.doc_epoch,
            revision: self.revision,
            trashed_at: self.trashed_at,
            purge_after: self.purge_after,
            legal_hold: self.legal_hold,
        }
    }
}

impl fmt::Debug for DriveItemRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriveItemRow")
            .field("item_id", &self.item_id)
            .field("parent_id", &self.parent_id)
            .field("kind", &self.kind)
            .field("name", &"[REDACTED]")
            .field("vault", &self.vault)
            .field("revision", &self.revision)
            .field("legal_hold", &self.legal_hold)
            .finish_non_exhaustive()
    }
}

/// Input for inserting a child row into `drive_items` and `item_ancestors`.
#[derive(Clone)]
pub struct NewDriveItem {
    pub item_id: ItemId,
    pub parent_id: ItemId,
    pub kind: ItemKind,
    pub name: String,
    pub owner_id: ActorId,
    pub boundary: AccessBoundary,
    pub vault: bool,
}

/// Row representation of `blobs`.
///
/// `vault` mirrors `blobs.encryption_mode`, which the database ties to the mode of the
/// item that stored the blob. A Standard blob carries its wrapped-key reference and
/// salt; a Vault blob carries none, because the server holds no key for it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobRow {
    pub blob_id: BlobId,
    pub object_id: ObjectId,
    /// The item that first stored the blob.
    pub item_id: ItemId,
    pub vault: bool,
    pub dek_id: Option<DekId>,
    pub key_version: Option<i32>,
    pub salt: Option<[u8; 32]>,
    pub purpose: BlobPurpose,
    pub object_version: i64,
    pub storage_mac: StorageMac,
    pub size_bytes: i64,
    pub state: BlobState,
    pub schema_ver: i16,
    /// SHA-256 of the stored bytes.
    pub sealed_digest: [u8; 32],
}

/// Salt and complete write dimensions of one Standard envelope, recorded in
/// `write_reservations` before any byte is encrypted. `(dek_id, salt)` is unique for
/// ever, so a key and nonce pair is never used for two different plaintexts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewReservation {
    pub item_id: ItemId,
    pub object_id: ObjectId,
    pub object_version: i64,
    pub purpose: BlobPurpose,
    pub dek_id: DekId,
    pub salt: [u8; 32],
    pub chunk_count: i32,
    pub total_len: i64,
}

/// The active key generation of a workspace, unwrapped for one write.
pub struct ActiveWorkspaceKey {
    pub dek_id: DekId,
    /// Generation number, stored as `blobs.key_version`.
    pub key_version: i32,
    pub key: SecretBytes,
}

/// Workspace keys of the Standard blob path.
///
/// The blob service holds no key of its own. It asks for the active generation when it
/// seals and for the generation a stored blob names (`blobs.dek_id`) when it opens, so a
/// blob sealed before a key rotation stays readable while its generation is retiring.
/// On PostgreSQL this is `storage::pg::PgWorkspaceKeys`: key rows come from
/// `workspace_keys`, and plaintext keys come from the S04-04 key broker, which rechecks
/// the row on every call and keeps a key in zeroizing memory for at most 60 seconds.
pub trait WorkspaceKeys: Send + Sync {
    /// The single generation new envelopes are sealed under.
    fn active(&self, scope: DriveScope, actor: ActorId) -> Result<ActiveWorkspaceKey, DriveError>;
    /// The generation `dek_id` of this workspace, while it may still decrypt.
    fn for_blob(
        &self,
        scope: DriveScope,
        actor: ActorId,
        dek_id: DekId,
    ) -> Result<SecretBytes, DriveError>;
    /// Durably reserve `(dek_id, salt)` and the write dimensions. Called before the
    /// envelope is sealed; reuse of a pair is a conflict.
    fn reserve(
        &self,
        scope: DriveScope,
        actor: ActorId,
        reservation: &NewReservation,
    ) -> Result<(), DriveError>;
}

/// Row representation of `uploads`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UploadRow {
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub item_id: ItemId,
    pub reserved: i64,
    pub expires_at: UnixTime,
    pub request_mac: Mac32,
    pub state: UploadState,
}

/// Row representation of `versions`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionRow {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub parent_version: Option<VersionId>,
    pub restored_from: Option<VersionId>,
    pub seq: i64,
    pub author_id: ActorId,
    pub op_id: OperationId,
    pub frontier: Vec<u8>,
    pub kind: VersionKind,
    pub original: BlobId,
    pub snapshot: BlobId,
    pub manifest: BlobId,
    pub projection: BlobId,
}

/// Input for inserting a new append-only `versions` row and advancing `drive_items.head_id`.
#[derive(Clone, Debug)]
pub struct NewVersionRow {
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub parent_version: Option<VersionId>,
    pub restored_from: Option<VersionId>,
    pub author_id: ActorId,
    pub op_id: OperationId,
    pub frontier: Vec<u8>,
    pub kind: VersionKind,
    pub original: BlobId,
    pub snapshot: BlobId,
    pub manifest: BlobId,
    pub projection: BlobId,
}

/// Encrypted regional outbox event queued atomically with a Drive mutation.
#[derive(Clone)]
pub struct OutboxInsert {
    pub event_id: EventId,
    pub topic: String,
    pub dedupe: Vec<u8>,
    pub payload_cipher: Vec<u8>,
    pub due_at: UnixTime,
}

impl fmt::Debug for OutboxInsert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxInsert")
            .field("event_id", &self.event_id)
            .field("topic", &self.topic)
            .field("due_at", &self.due_at)
            .finish_non_exhaustive()
    }
}

/// Outcome of cascading item purge before blob GC evaluation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PurgeCascadeOutcome {
    pub deleted_items: usize,
    pub deleted_versions: usize,
    pub candidate_blobs: Vec<BlobId>,
    pub released_reserved_bytes: i64,
}

/// Counter reconciliation report comparing `workspaces.{used,reserved}_bytes` against
/// `blobs(state IN ('ready','deleting'))` and `uploads(state = 'open')`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CounterReconciliation {
    pub recorded_used: i64,
    pub actual_used: i64,
    pub recorded_reserved: i64,
    pub actual_reserved: i64,
    pub repaired: bool,
}

impl CounterReconciliation {
    pub const fn is_consistent(self) -> bool {
        self.recorded_used == self.actual_used && self.recorded_reserved == self.actual_reserved
    }
}

/// Low-level transactional database operations executed inside a scoped PostgreSQL transaction.
pub trait DriveTxBackend:
    acl::AclTxBackend + search::SearchTxBackend + templates::TemplateTxBackend
{
    fn ensure_organization(&mut self, tenant_id: TenantId) -> Result<(), DriveError>;
    fn insert_workspace(&mut self, scope: DriveScope, quota_bytes: i64) -> Result<(), DriveError>;
    fn lock_workspace(&mut self, scope: DriveScope) -> Result<WorkspaceRow, DriveError>;
    fn get_workspace(&mut self, scope: DriveScope) -> Result<WorkspaceRow, DriveError>;
    fn bump_acl_epoch(&mut self, scope: DriveScope) -> Result<AclEpoch, DriveError>;
    fn try_reserve_quota(
        &mut self,
        scope: DriveScope,
        delta: i64,
    ) -> Result<Option<i64>, DriveError>;
    fn adjust_workspace_counters(
        &mut self,
        scope: DriveScope,
        used_delta: i64,
        reserved_delta: i64,
    ) -> Result<(), DriveError>;
    fn set_workspace_quota(
        &mut self,
        scope: DriveScope,
        quota_bytes: i64,
    ) -> Result<(), DriveError>;
    fn reconcile_workspace_counters(
        &mut self,
        scope: DriveScope,
        repair: bool,
    ) -> Result<CounterReconciliation, DriveError>;

    fn insert_root_folder(
        &mut self,
        scope: DriveScope,
        root_id: ItemId,
        owner_id: ActorId,
        name: &str,
        vault: bool,
    ) -> Result<DriveItemRow, DriveError>;
    fn get_root_id(&mut self, scope: DriveScope) -> Result<ItemId, DriveError>;
    fn insert_child_item(
        &mut self,
        scope: DriveScope,
        item: &NewDriveItem,
    ) -> Result<DriveItemRow, DriveError>;
    fn lock_items_sorted(
        &mut self,
        scope: DriveScope,
        item_ids: &[ItemId],
    ) -> Result<Vec<DriveItemRow>, DriveError>;
    fn get_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Option<DriveItemRow>, DriveError>;
    fn is_item_live(&mut self, scope: DriveScope, item_id: ItemId) -> Result<bool, DriveError>;
    fn is_ancestor(
        &mut self,
        scope: DriveScope,
        ancestor_id: ItemId,
        descendant_id: ItemId,
    ) -> Result<bool, DriveError>;
    fn item_depth(&mut self, scope: DriveScope, item_id: ItemId) -> Result<u32, DriveError>;
    fn subtree_height(&mut self, scope: DriveScope, root_id: ItemId) -> Result<u32, DriveError>;
    fn move_subtree_closure(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        dest_id: ItemId,
    ) -> Result<Revision, DriveError>;
    /// [`Self::move_subtree_closure`] without moving the ACL epoch. Restore reconcile only,
    /// which raises the epoch once, when it lifts the fence.
    fn move_subtree_fenced(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        dest_id: ItemId,
    ) -> Result<Revision, DriveError>;
    fn rename_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        name: &str,
    ) -> Result<Revision, DriveError>;
    fn list_live_children(
        &mut self,
        scope: DriveScope,
        parent_id: ItemId,
        after_item: Option<ItemId>,
        limit: u32,
    ) -> Result<Vec<DriveItemRow>, DriveError>;

    fn mark_item_trashed(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        trashed_at: UnixTime,
        purge_after: Deadline,
    ) -> Result<(Revision, Deadline), DriveError>;
    fn list_trashed_roots(&mut self, scope: DriveScope) -> Result<Vec<DriveItemRow>, DriveError>;
    fn clear_item_trashed(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Revision, DriveError>;
    fn set_legal_hold(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        held: bool,
    ) -> Result<(), DriveError>;
    fn find_due_trash_roots(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<Vec<DriveItemRow>, DriveError>;
    fn subtree_items_by_depth_desc(
        &mut self,
        scope: DriveScope,
        root_id: ItemId,
    ) -> Result<Vec<(DriveItemRow, u32)>, DriveError>;
    fn ancestors_of_item(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
    ) -> Result<Vec<DriveItemRow>, DriveError>;
    fn reparent_subtree_for_purge(
        &mut self,
        scope: DriveScope,
        subtree_root: ItemId,
        new_parent: ItemId,
    ) -> Result<(), DriveError>;
    fn purge_items_cascade(
        &mut self,
        scope: DriveScope,
        item_ids_desc: &[ItemId],
    ) -> Result<PurgeCascadeOutcome, DriveError>;

    fn get_upload_for_update(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<UploadRow>, DriveError>;
    fn insert_upload(&mut self, scope: DriveScope, upload: &UploadRow) -> Result<(), DriveError>;
    fn extend_upload_reservation(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
        delta: i64,
    ) -> Result<(), DriveError>;
    fn mark_upload_committed(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<(), DriveError>;
    fn reap_expired_uploads(
        &mut self,
        scope: DriveScope,
        now: UnixTime,
    ) -> Result<(u64, i64), DriveError>;

    fn get_blob(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<BlobRow>, DriveError>;
    /// Record a Standard write reservation inside the current transaction.
    fn reserve_write(
        &mut self,
        scope: DriveScope,
        reservation: &NewReservation,
    ) -> Result<(), DriveError>;
    /// Insert a ready blob. A Standard blob must name a `(dek_id, salt)` that was
    /// reserved for exactly this envelope before it was sealed
    /// ([`WorkspaceKeys::reserve`]); a Vault blob has no reservation.
    fn insert_blob_ready(&mut self, scope: DriveScope, blob: &BlobRow) -> Result<bool, DriveError>;
    fn insert_version_and_advance_head(
        &mut self,
        scope: DriveScope,
        version: &NewVersionRow,
    ) -> Result<(i64, Revision), DriveError>;
    fn find_version_by_op(
        &mut self,
        scope: DriveScope,
        op_id: OperationId,
    ) -> Result<Option<VersionRow>, DriveError>;
    fn get_version(
        &mut self,
        scope: DriveScope,
        item_id: ItemId,
        version_id: VersionId,
    ) -> Result<Option<VersionRow>, DriveError>;
    fn is_blob_referenced(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<bool, DriveError>;
    fn mark_blob_deleting(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<BlobRow>, DriveError>;
    fn delete_deleting_blob_and_free_used(
        &mut self,
        scope: DriveScope,
        blob_id: BlobId,
    ) -> Result<Option<i64>, DriveError>;
    fn list_active_storage_macs(
        &mut self,
        scope: DriveScope,
    ) -> Result<Vec<StorageMac>, DriveError>;
    fn enqueue_outbox(&mut self, scope: DriveScope, event: &OutboxInsert)
        -> Result<(), DriveError>;
}

/// Transaction bound to an immutable regional `(tenant_id, workspace_id, region)` scope
/// and a non-owner, `NOBYPASSRLS` service role.
pub struct ScopedTx<'a> {
    scope: DriveScope,
    role: DriveDbRole,
    backend: &'a mut dyn DriveTxBackend,
}

impl<'a> ScopedTx<'a> {
    pub fn new(scope: DriveScope, role: DriveDbRole, backend: &'a mut dyn DriveTxBackend) -> Self {
        Self {
            scope,
            role,
            backend,
        }
    }

    pub fn scope(&self) -> DriveScope {
        self.scope
    }

    pub fn role(&self) -> DriveDbRole {
        self.role
    }

    pub(crate) fn backend(&mut self) -> &mut dyn DriveTxBackend {
        self.backend
    }
}

/// Effective item authorization hook. Every Drive service enforces its checks through the
/// transaction-aware `*_in` methods after acquiring row locks.
///
/// [`acl::AclAuthority`] implements them with the closure-based ACL resolver, reading
/// grants, membership and the workspace epoch from the same primary transaction. Its
/// transaction-less methods always deny, because rights cannot be resolved without the
/// primary. Test doubles implement only the transaction-less methods and inherit the
/// defaults.
pub trait DriveAuthorizer: Send + Sync {
    fn can_read(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool;
    fn can_edit(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool;
    fn is_owner(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool;

    fn can_read_in(
        &self,
        _tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.can_read(scope, actor, item)
    }

    fn can_edit_in(
        &self,
        _tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.can_edit(scope, actor, item)
    }

    fn is_owner_in(
        &self,
        _tx: &mut dyn DriveTxBackend,
        scope: DriveScope,
        actor: ActorId,
        item: &DriveItemRow,
    ) -> bool {
        self.is_owner(scope, actor, item)
    }

    /// Record in the region's revocation ledger that a Drive change (a move, the Trash, a
    /// permanent deletion) took access away, inside its transaction and at the ACL epoch
    /// it left, so a restore from an older backup cannot give the access back. A failure
    /// must fail the change. Every authorizer answers this itself: there is no default.
    fn record_revocation(
        &self,
        tx: &mut ScopedTx<'_>,
        revocation: acl::AclRevocation,
        epoch: AclEpoch,
    ) -> Result<(), DriveError>;

    /// Record one permanent deletion of `items` (top down) as a single ledger entry. The
    /// same rules as [`Self::record_revocation`].
    fn record_purge(
        &self,
        tx: &mut ScopedTx<'_>,
        items: &[ItemId],
        epoch: AclEpoch,
    ) -> Result<(), DriveError>;
}

/// Simple grant level for test doubles that do not exercise the ACL tables.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum GrantLevel {
    None = 0,
    Viewer = 1,
    Commenter = 2,
    Editor = 3,
    Owner = 4,
}

/// Test authorizer that honors direct item ownership (`item.owner_id == actor`) plus
/// explicit workspace/item grants with synchronous revocation support.
#[derive(Default)]
pub struct TestAuthorizer {
    grants: Mutex<BTreeMap<(TenantId, WorkspaceId, ActorId, ItemId), GrantLevel>>,
    workspace_grants: Mutex<BTreeMap<(TenantId, WorkspaceId, ActorId), GrantLevel>>,
    revoked_actors: Mutex<BTreeSet<(TenantId, WorkspaceId, ActorId)>>,
}

impl TestAuthorizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn grant_item(
        &self,
        scope: DriveScope,
        actor: ActorId,
        item_id: ItemId,
        level: GrantLevel,
    ) {
        let mut grants = self.grants.lock().unwrap_or_else(|e| e.into_inner());
        grants.insert((scope.tenant_id, scope.workspace_id, actor, item_id), level);
    }

    pub fn grant_workspace(&self, scope: DriveScope, actor: ActorId, level: GrantLevel) {
        let mut grants = self
            .workspace_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        grants.insert((scope.tenant_id, scope.workspace_id, actor), level);
    }

    pub fn revoke_item(&self, scope: DriveScope, actor: ActorId, item_id: ItemId) {
        let mut grants = self.grants.lock().unwrap_or_else(|e| e.into_inner());
        grants.remove(&(scope.tenant_id, scope.workspace_id, actor, item_id));
    }

    pub fn revoke_actor(&self, scope: DriveScope, actor: ActorId) {
        let mut revoked = self
            .revoked_actors
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        revoked.insert((scope.tenant_id, scope.workspace_id, actor));
    }

    fn effective(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> GrantLevel {
        if self
            .revoked_actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(scope.tenant_id, scope.workspace_id, actor))
        {
            return GrantLevel::None;
        }
        let mut level = if item.owner_id == actor {
            GrantLevel::Owner
        } else {
            GrantLevel::None
        };
        if let Some(&g) = self.grants.lock().unwrap_or_else(|e| e.into_inner()).get(&(
            scope.tenant_id,
            scope.workspace_id,
            actor,
            item.item_id,
        )) {
            level = level.max(g);
        }
        if let Some(&wg) = self
            .workspace_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(scope.tenant_id, scope.workspace_id, actor))
        {
            level = level.max(wg);
        }
        level
    }
}

impl DriveAuthorizer for TestAuthorizer {
    fn can_read(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool {
        self.effective(scope, actor, item) >= GrantLevel::Viewer
    }

    fn can_edit(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool {
        self.effective(scope, actor, item) >= GrantLevel::Editor
    }

    fn is_owner(&self, scope: DriveScope, actor: ActorId, item: &DriveItemRow) -> bool {
        self.effective(scope, actor, item) >= GrantLevel::Owner
    }

    /// No ACL tables, so no ledger.
    fn record_revocation(
        &self,
        _: &mut ScopedTx<'_>,
        _: acl::AclRevocation,
        _: AclEpoch,
    ) -> Result<(), DriveError> {
        Ok(())
    }

    /// No ACL tables, so no ledger.
    fn record_purge(
        &self,
        _: &mut ScopedTx<'_>,
        _: &[ItemId],
        _: AclEpoch,
    ) -> Result<(), DriveError> {
        Ok(())
    }
}

/// External retention hold and snapshot pin checker consulted during purge and blob GC.
pub trait RetentionHoldChecker: Send + Sync {
    fn item_hold(&self, scope: DriveScope, item_id: ItemId) -> HoldResult;
    fn is_blob_pinned(&self, scope: DriveScope, blob_id: BlobId) -> bool;
}

/// In-memory retention pin store for tests (active snapshot pins and signing retention).
#[derive(Default)]
pub struct InMemoryRetentionHolds {
    item_holds: Mutex<BTreeMap<(TenantId, WorkspaceId, ItemId), HoldResult>>,
    blob_pins: Mutex<BTreeSet<(TenantId, WorkspaceId, BlobId)>>,
}

impl InMemoryRetentionHolds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_item_hold(&self, scope: DriveScope, item_id: ItemId, hold: HoldResult) {
        let mut holds = self.item_holds.lock().unwrap_or_else(|e| e.into_inner());
        if hold == HoldResult::None {
            holds.remove(&(scope.tenant_id, scope.workspace_id, item_id));
        } else {
            holds.insert((scope.tenant_id, scope.workspace_id, item_id), hold);
        }
    }

    pub fn pin_blob(&self, scope: DriveScope, blob_id: BlobId) {
        let mut pins = self.blob_pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.insert((scope.tenant_id, scope.workspace_id, blob_id));
    }

    pub fn unpin_blob(&self, scope: DriveScope, blob_id: BlobId) {
        let mut pins = self.blob_pins.lock().unwrap_or_else(|e| e.into_inner());
        pins.remove(&(scope.tenant_id, scope.workspace_id, blob_id));
    }
}

impl RetentionHoldChecker for InMemoryRetentionHolds {
    fn item_hold(&self, scope: DriveScope, item_id: ItemId) -> HoldResult {
        self.item_holds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(scope.tenant_id, scope.workspace_id, item_id))
            .copied()
            .unwrap_or(HoldResult::None)
    }

    fn is_blob_pinned(&self, scope: DriveScope, blob_id: BlobId) -> bool {
        self.blob_pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(scope.tenant_id, scope.workspace_id, blob_id))
    }
}

/// Stored object entry returned by regional object-storage prefix listing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredObjectEntry {
    pub key: String,
    pub len: u64,
    pub created_at: UnixTime,
}

/// Private regional object storage abstraction (KSA S3 for `me-ksa`; EU/US R2 or S3).
/// Never exposes raw URLs to clients.
pub trait ObjectStorage: Send + Sync {
    fn put_verified(
        &self,
        key: &str,
        bytes: &[u8],
        expected_sha256: [u8; 32],
        now: UnixTime,
    ) -> Result<(), DriveError>;
    fn get(&self, key: &str) -> Result<Vec<u8>, DriveError>;
    fn delete(&self, key: &str) -> Result<bool, DriveError>;
    fn list_prefix(&self, prefix: &str) -> Result<Vec<StoredObjectEntry>, DriveError>;
}

struct StoredObject {
    bytes: Vec<u8>,
    created_at: UnixTime,
}

/// Thread-safe in-memory regional object store with fault-injection helpers for tests.
#[derive(Default)]
pub struct InMemoryObjectStorage {
    objects: Mutex<BTreeMap<String, StoredObject>>,
    drop_next_delete_ack: Mutex<bool>,
}

impl InMemoryObjectStorage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Test fault: delete the object in storage, then return `Unavailable` to simulate
    /// a lost deletion acknowledgement so GC retry idempotency can be verified.
    pub fn fail_next_delete_ack(&self) {
        *self
            .drop_next_delete_ack
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = true;
    }

    /// Test fault: corrupt one byte of stored ciphertext to verify MKS1 tamper detection.
    pub fn corrupt_object_byte(&self, key: &str, index: usize) -> bool {
        let mut map = self.objects.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(obj) = map.get_mut(key) {
            if let Some(byte) = obj.bytes.get_mut(index) {
                *byte ^= 0xFF;
                return true;
            }
        }
        false
    }

    /// Count stored objects (for tests).
    pub fn len(&self) -> usize {
        self.objects.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl ObjectStorage for InMemoryObjectStorage {
    fn put_verified(
        &self,
        key: &str,
        bytes: &[u8],
        expected_sha256: [u8; 32],
        now: UnixTime,
    ) -> Result<(), DriveError> {
        if maktab_crypto::sha256(bytes) != expected_sha256 {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let mut map = self.objects.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            key.to_owned(),
            StoredObject {
                bytes: bytes.to_vec(),
                created_at: now,
            },
        );
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Vec<u8>, DriveError> {
        let map = self.objects.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key)
            .map(|o| o.bytes.clone())
            .ok_or_else(|| DriveError::new(DriveErrorCode::NotFound))
    }

    fn delete(&self, key: &str) -> Result<bool, DriveError> {
        let existed = self
            .objects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
            .is_some();
        let mut drop_ack = self
            .drop_next_delete_ack
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *drop_ack {
            *drop_ack = false;
            return Err(DriveError::new(DriveErrorCode::Unavailable));
        }
        Ok(existed)
    }

    fn list_prefix(&self, prefix: &str) -> Result<Vec<StoredObjectEntry>, DriveError> {
        let map = self.objects.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| StoredObjectEntry {
                key: k.clone(),
                len: v.bytes.len() as u64,
                created_at: v.created_at,
            })
            .collect())
    }
}

/// Files opened by Drive and connected agents must agree on type. The extension is
/// only a selection hint and cannot authorize an operation or replace content checks.
pub fn drive_format(
    app: maktab_protocol::AppType,
    extension: &str,
    mime: Option<&str>,
) -> Option<maktab_protocol::web::LocalFormat> {
    use maktab_protocol::web::LocalFormat;
    let format = LocalFormat::from_extension(extension)?;
    if format.engine().to_app_type() != app
        || mime.is_some_and(|m| LocalFormat::from_mime(m) != Some(format))
    {
        return None;
    }
    tracing::debug!(name:"drive.format",format=format.as_str());
    Some(format)
}

#[test]
fn drive_media_types_are_bound_to_their_engine_and_suffix() {
    use maktab_protocol::web::LocalFormat;
    for format in LocalFormat::ALL {
        assert_eq!(
            drive_format(
                format.engine().to_app_type(),
                format.extension(),
                Some(format.mime_type())
            ),
            Some(format)
        );
    }
    assert_eq!(
        drive_format(maktab_protocol::AppType::Nosos, "ods", None),
        None
    );
    assert_eq!(
        drive_format(
            maktab_protocol::AppType::Nosos,
            "odt",
            Some("application/pdf")
        ),
        None
    );
}
