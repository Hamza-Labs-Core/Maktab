//! Workspace-HMAC deduplicating blob store, MKS1 streaming staging, atomic version commit
//! and reference-checked garbage collection (S06-01).

use crate::clock::Clock;
use crate::drive::{
    BlobRow, DriveAuthorizer, DriveDbRole, DriveError, NewReservation, NewVersionRow,
    ObjectStorage, OutboxInsert, RetentionHoldChecker, ScopedTx, WorkspaceKeys,
};
use maktab_crypto::blob::{
    open_standard_envelope, seal_standard_envelope, BlobEnvelopeContext, WorkspaceBlobKeys,
    MKS1_MAX_CHUNK_BYTES, MKS1_SALT_LEN, MKS1_SCHEMA_VER,
};
use maktab_crypto::{sha256, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobId, BlobPurpose, BlobState, ByteBucket, CommitUploadResponse, DekId, DriveErrorCode,
    DriveOutcome, DriveScope, EventId, ItemId, ObjectId, StorageMac, UploadState, VersionId,
    VersionKind, DEFAULT_UPLOAD_LEASE_SECS,
};
use maktab_protocol::{ActorId, OperationId};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Bounded byte stream delivered through regional ingress (outside the quota lock).
#[derive(Clone)]
pub struct ByteStream {
    chunks: Vec<Vec<u8>>,
}

impl ByteStream {
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            chunks: vec![bytes.into()],
        }
    }

    pub fn from_chunks(chunks: Vec<Vec<u8>>) -> Self {
        Self { chunks }
    }

    /// Check all chunks before staging, without copying the body.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn check_sharing_size(&self, limit: u64) -> Result<(), DriveError> {
        let mut remaining = limit;
        for chunk in &self.chunks {
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .ok_or_else(|| DriveError::file_limit(limit))?;
        }
        Ok(())
    }

    /// Collect all chunks while rejecting payloads exceeding `max_bytes` before buffering further.
    pub fn collect_bounded(self, max_bytes: u64) -> Result<Vec<u8>, DriveError> {
        let mut total: u64 = 0;
        let mut out = Vec::new();
        for chunk in self.chunks {
            total = total
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
            if total > max_bytes {
                return Err(DriveError::new(DriveErrorCode::PayloadTooLarge));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

/// Upload reservation lease passed into [`BlobStore::stage`] (outside any DB write lock).
///
/// `vault` only selects how the bytes are staged. It is not the mode of the item: the
/// commit compares every staged blob with `drive_items.encryption_mode` under the item
/// lock and the database rejects a blob whose mode differs from its item.
#[derive(Clone, Copy, Debug)]
pub struct UploadLease {
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub item_id: ItemId,
    pub reserved_bytes: u64,
    pub expires_at: UnixTime,
    pub vault: bool,
}

/// Magic of a stored Vault object. The client ciphertext follows a 22-byte header
/// (`MKV1`, the purpose code, the object ID) that binds the stored bytes to one blob
/// through the workspace storage MAC. The server holds no key for the ciphertext.
const VAULT_FRAME_MAGIC: &[u8; 4] = b"MKV1";
const VAULT_FRAME_HEADER_LEN: usize = 22;

fn vault_frame(purpose: BlobPurpose, object_id: ObjectId, ciphertext: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(VAULT_FRAME_HEADER_LEN + ciphertext.len());
    out.extend_from_slice(VAULT_FRAME_MAGIC);
    out.extend_from_slice(&purpose.code().to_be_bytes());
    out.extend_from_slice(object_id.0.as_bytes());
    out.extend_from_slice(ciphertext);
    out
}

/// The client ciphertext of a stored Vault object, when its header names this blob.
fn open_vault_frame(purpose: BlobPurpose, object_id: ObjectId, stored: &[u8]) -> Option<&[u8]> {
    let header = stored.get(..VAULT_FRAME_HEADER_LEN)?;
    let expected = vault_frame(purpose, object_id, &[]);
    if header != expected.as_slice() {
        return None;
    }
    stored.get(VAULT_FRAME_HEADER_LEN..)
}

/// Verified staged blob ready for atomic commit.
/// Tracks content bytes and encryption overhead separately.
#[derive(Clone, Debug)]
pub struct StagedBlob {
    pub blob_id: BlobId,
    pub object_id: ObjectId,
    /// Workspace key generation, key version and salt of a Standard envelope. All three
    /// are `None` for a Vault blob, which is stored without a server key.
    pub dek_id: Option<DekId>,
    pub key_version: Option<i32>,
    pub salt: Option<[u8; MKS1_SALT_LEN]>,
    pub purpose: BlobPurpose,
    pub object_version: i64,
    pub storage_mac: StorageMac,
    /// Exact plaintext (or Vault client ciphertext) byte count charged to workspace quota.
    pub content_bytes: u64,
    /// MKS1 framing/tag overhead tracked separately from user quota.
    pub encryption_overhead_bytes: u64,
    pub sealed_len: u64,
    /// SHA-256 of the stored bytes.
    pub sealed_digest: [u8; 32],
    /// MKS1 chunk count of a Standard envelope (1 for a Vault object).
    pub chunk_count: u32,
}

impl StagedBlob {
    /// A blob that is already stored, to be named by a new version.
    pub(crate) fn stored(row: &BlobRow) -> Result<Self, DriveError> {
        Ok(Self {
            blob_id: row.blob_id,
            object_id: row.object_id,
            dek_id: row.dek_id,
            key_version: row.key_version,
            salt: row.salt,
            purpose: row.purpose,
            object_version: row.object_version,
            storage_mac: row.storage_mac,
            content_bytes: u64::try_from(row.size_bytes)
                .map_err(|_| DriveError::new(DriveErrorCode::Conflict))?,
            // Counted when the blob was stored.
            encryption_overhead_bytes: 0,
            sealed_len: 0,
            sealed_digest: row.sealed_digest,
            chunk_count: 0,
        })
    }
}

/// Complete four-part immutable version commit payload (`POST I/uploads/{op}/commit`).
#[derive(Clone, Debug)]
pub struct VersionParts {
    pub op_id: OperationId,
    pub actor_id: ActorId,
    pub item_id: ItemId,
    pub version_id: VersionId,
    pub expected_head: Option<VersionId>,
    pub kind: VersionKind,
    pub restored_from: Option<VersionId>,
    pub frontier: Vec<u8>,
    pub original: StagedBlob,
    pub snapshot: StagedBlob,
    pub manifest: StagedBlob,
    pub projection: StagedBlob,
}

impl VersionParts {
    fn all_parts(&self) -> [&StagedBlob; 4] {
        [
            &self.original,
            &self.snapshot,
            &self.manifest,
            &self.projection,
        ]
    }
}

/// S06-01 Blob store contract.
pub trait BlobStore {
    fn stage(
        &self,
        lease: &UploadLease,
        purpose: BlobPurpose,
        bytes: ByteStream,
    ) -> impl Future<Output = Result<StagedBlob, DriveError>> + Send + '_;

    fn finalize(&self, tx: &mut ScopedTx<'_>, parts: VersionParts)
        -> Result<VersionId, DriveError>;
}

/// Minimum clock-skew cushion added to `max_upload_lease_secs` for orphan storage sweeps.
pub const ORPHAN_GRACE_SKEW_SECS: u64 = 300;

/// Regional workspace-scoped blob service with MKS1 chunked encryption, workspace-private
/// HMAC dedup/addressing and reference-checked garbage collection.
///
/// It holds no workspace key. Each write asks [`WorkspaceKeys`] for the active generation
/// and each read for the generation the blob row names, so a key rotation never strands
/// older blobs.
pub struct DriveBlobService {
    authorizer: Arc<dyn DriveAuthorizer>,
    holds: Arc<dyn RetentionHoldChecker>,
    workspace_keys: Arc<dyn WorkspaceKeys>,
    storage: Arc<dyn ObjectStorage>,
    clock: Arc<dyn Clock>,
    rng: Arc<dyn SecureRandom>,
    keys: WorkspaceBlobKeys,
    policy_max_upload_bytes: u64,
    max_upload_lease_secs: u64,
    chunk_size: usize,
    encryption_overhead_bytes: AtomicU64,
}

impl DriveBlobService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        authorizer: Arc<dyn DriveAuthorizer>,
        holds: Arc<dyn RetentionHoldChecker>,
        workspace_keys: Arc<dyn WorkspaceKeys>,
        storage: Arc<dyn ObjectStorage>,
        clock: Arc<dyn Clock>,
        rng: Arc<dyn SecureRandom>,
        keys: WorkspaceBlobKeys,
        policy_max_upload_bytes: u64,
    ) -> Self {
        Self {
            authorizer,
            holds,
            workspace_keys,
            storage,
            clock,
            rng,
            keys,
            policy_max_upload_bytes,
            max_upload_lease_secs: DEFAULT_UPLOAD_LEASE_SECS,
            chunk_size: MKS1_MAX_CHUNK_BYTES,
            encryption_overhead_bytes: AtomicU64::new(0),
        }
    }

    /// Override maximum upload lease duration used to bound orphan sweep grace periods.
    pub fn with_max_upload_lease_secs(mut self, max_upload_lease_secs: u64) -> Self {
        self.max_upload_lease_secs = max_upload_lease_secs.max(1);
        self
    }

    /// Override chunk size (bounded to `1..=MKS1_MAX_CHUNK_BYTES`) for multi-chunk tests.
    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.chunk_size = chunk_size.clamp(1, MKS1_MAX_CHUNK_BYTES);
        self
    }

    /// Cumulative encryption overhead tracked separately from `workspaces.used_bytes`.
    pub fn encryption_overhead_bytes(&self) -> u64 {
        self.encryption_overhead_bytes.load(Ordering::Relaxed)
    }

    pub fn keys(&self) -> &WorkspaceBlobKeys {
        &self.keys
    }

    /// Scope of the workspace this service was built for.
    fn key_scope(&self) -> DriveScope {
        DriveScope {
            tenant_id: self.keys.tenant_id(),
            workspace_id: self.keys.workspace_id(),
            region: self.keys.region(),
        }
    }

    /// Stage and durably write one blob outside any database quota lock.
    ///
    /// Staging makes nothing readable. A Standard original becomes a version only after
    /// upload quarantine published the same bytes for the same item and version
    /// ([`crate::upload::pg::PgIntake`]); the database refuses the version otherwise.
    pub fn stage_sync(
        &self,
        lease: &UploadLease,
        purpose: BlobPurpose,
        bytes: ByteStream,
    ) -> Result<StagedBlob, DriveError> {
        // A quarantine envelope is addressed by its upload and written only by the intake.
        if purpose == BlobPurpose::Quarantine {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        self.stage_as(None, lease, purpose, None, bytes)
    }

    /// Stage one blob while recording its `write_reservations` row in `tx` so a newly
    /// inserted item's uncommitted `item_identities` row satisfies `write_reservations_identity_fk`.
    pub(crate) fn stage_sync_in(
        &self,
        tx: &mut ScopedTx<'_>,
        lease: &UploadLease,
        purpose: BlobPurpose,
        bytes: ByteStream,
    ) -> Result<StagedBlob, DriveError> {
        // A quarantine envelope is addressed by its upload and written only by the intake.
        if purpose == BlobPurpose::Quarantine {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        self.stage_as(Some(tx), lease, purpose, None, bytes)
    }

    /// Seal uploaded bytes that nothing has validated yet as the private quarantine
    /// envelope of `upload`. Its object ID is the upload ID, so the envelope can be
    /// opened again from the upload row alone, and its purpose is `Quarantine`, so it can
    /// never be opened as a version blob.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn stage_quarantine(
        &self,
        lease: &UploadLease,
        upload: Uuid,
        bytes: ByteStream,
    ) -> Result<StagedBlob, DriveError> {
        if lease.vault {
            return Err(DriveError::new(DriveErrorCode::VaultBoundaryViolation));
        }
        self.stage_as(
            None,
            lease,
            BlobPurpose::Quarantine,
            Some(ObjectId(upload)),
            bytes,
        )
    }

    /// Read back and authenticate the quarantine envelope of `upload`: the workspace
    /// storage MAC, the envelope context, every chunk tag and the exact length.
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn open_quarantined(
        &self,
        actor: ActorId,
        upload: Uuid,
        dek_id: DekId,
        salt: [u8; MKS1_SALT_LEN],
        storage_mac: &StorageMac,
        expected_len: u64,
    ) -> Result<SecretBytes, DriveError> {
        let scope = self.key_scope();
        let sealed = self
            .storage
            .get(&self.keys.storage_object_key(storage_mac))?;
        if self.keys.compute_storage_mac(&sealed) != *storage_mac {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        let dek = self.workspace_keys.for_blob(scope, actor, dek_id)?;
        let ctx = BlobEnvelopeContext {
            region: scope.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            object_id: ObjectId(upload),
            object_version: 1,
            purpose: BlobPurpose::Quarantine,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id,
        };
        let plaintext = open_standard_envelope(&dek, &ctx, Some(salt), &sealed)
            .map_err(|_| DriveErrorCode::Conflict)?;
        if plaintext.len() as u64 != expected_len {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        Ok(plaintext)
    }

    /// Whether `actor` may still publish into `item_id`: the item is a live Standard
    /// file and the actor can edit it now, resolved in this transaction.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn may_publish(
        &self,
        tx: &mut ScopedTx<'_>,
        actor: ActorId,
        item_id: ItemId,
    ) -> Result<bool, DriveError> {
        let scope = tx.scope();
        let Some(item) = tx.backend().get_item(scope, item_id)? else {
            return Ok(false);
        };
        Ok(!item.vault
            && !item.kind.is_folder()
            && tx.backend().is_item_live(scope, item.item_id)?
            && self
                .authorizer
                .can_edit_in(tx.backend(), scope, actor, &item))
    }

    /// The single write path of a blob. `tx` records the write reservation in that
    /// transaction, and `object` fixes the object ID of a quarantine envelope.
    fn stage_as(
        &self,
        tx: Option<&mut ScopedTx<'_>>,
        lease: &UploadLease,
        purpose: BlobPurpose,
        object: Option<ObjectId>,
        bytes: ByteStream,
    ) -> Result<StagedBlob, DriveError> {
        if self.clock.now() > lease.expires_at {
            return Err(DriveError::new(DriveErrorCode::UploadExpired));
        }
        let ceiling = self.policy_max_upload_bytes.min(lease.reserved_bytes);
        let raw = bytes.collect_bounded(ceiling)?;
        let content_bytes = raw.len() as u64;

        // 1. Workspace+purpose-private dedup ID over exact content bytes (or Vault ciphertext).
        let blob_id = self.keys.compute_blob_id(purpose, &raw);

        // 2. Fresh immutable random object_id, unless the caller names the object.
        let object_id = match object {
            Some(object_id) => object_id,
            None => {
                let obj_bytes: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
                    .map_err(|_| DriveErrorCode::Unavailable)?;
                ObjectId(Uuid::from_bytes(obj_bytes))
            }
        };
        let object_version: u64 = 1;

        // Vault: the bytes are client ciphertext. They are stored as they are behind a
        // binding header, with no server key, salt or envelope.
        if lease.vault {
            let stored = vault_frame(purpose, object_id, &raw);
            let sealed_len = stored.len() as u64;
            let storage_mac = self.keys.compute_storage_mac(&stored);
            let object_key = self.keys.storage_object_key(&storage_mac);
            let sealed_digest = sha256(&stored);
            self.storage
                .put_verified(&object_key, &stored, sealed_digest, self.clock.now())?;
            return Ok(StagedBlob {
                blob_id,
                object_id,
                dek_id: None,
                key_version: None,
                salt: None,
                purpose,
                object_version: object_version as i64,
                storage_mac,
                content_bytes,
                encryption_overhead_bytes: sealed_len.saturating_sub(content_bytes),
                sealed_len,
                sealed_digest,
                chunk_count: 1,
            });
        }

        // Standard: fresh 32-byte salt.
        let salt: [u8; MKS1_SALT_LEN] = maktab_crypto::random_array(self.rng.as_ref())
            .map_err(|_| DriveErrorCode::Unavailable)?;

        // 3. The active workspace key generation, through the key broker.
        let scope = self.key_scope();
        let active = self.workspace_keys.active(scope, lease.actor_id)?;
        let chunk_count = u32::try_from(raw.len().div_ceil(self.chunk_size).max(1))
            .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;

        // 4. Reserve `(dek_id, salt)` and the complete write dimensions before any byte is
        //    encrypted. A reused pair is refused here, so nothing is ever sealed twice
        //    under one derived key.
        let reservation = NewReservation {
            item_id: lease.item_id,
            object_id,
            object_version: object_version as i64,
            purpose,
            dek_id: active.dek_id,
            salt,
            chunk_count: i32::try_from(chunk_count)
                .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?,
            total_len: i64::try_from(content_bytes)
                .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?,
        };
        match tx {
            Some(scoped) => scoped.backend().reserve_write(scope, &reservation)?,
            None => self
                .workspace_keys
                .reserve(scope, lease.actor_id, &reservation)?,
        }

        // 5. Seal with the MKS1 envelope.
        let env_ctx = BlobEnvelopeContext {
            region: self.keys.region(),
            tenant_id: self.keys.tenant_id(),
            workspace_id: self.keys.workspace_id(),
            object_id,
            object_version,
            purpose,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id: active.dek_id,
        };
        let sealed = seal_standard_envelope(&active.key, salt, &env_ctx, &raw, self.chunk_size)
            .map_err(|_| DriveErrorCode::Unavailable)?;
        let sealed_len = sealed.len() as u64;
        let encryption_overhead_bytes = sealed_len.saturating_sub(content_bytes);

        // 6. Address private physical storage via separate workspace address key & verify upload.
        let storage_mac = self.keys.compute_storage_mac(&sealed);
        let object_key = self.keys.storage_object_key(&storage_mac);
        let sealed_sha = sha256(&sealed);
        self.storage
            .put_verified(&object_key, &sealed, sealed_sha, self.clock.now())?;

        Ok(StagedBlob {
            blob_id,
            object_id,
            dek_id: Some(active.dek_id),
            key_version: Some(active.key_version),
            salt: Some(salt),
            purpose,
            object_version: object_version as i64,
            storage_mac,
            content_bytes,
            encryption_overhead_bytes,
            sealed_len,
            sealed_digest: sealed_sha,
            chunk_count,
        })
    }

    /// Commit staged blobs, release reservation, charge only newly stored content bytes,
    /// append an immutable version, advance head and queue encrypted indexing atomically.
    pub fn finalize_version(
        &self,
        tx: &mut ScopedTx<'_>,
        parts: VersionParts,
    ) -> Result<CommitUploadResponse, DriveError> {
        let scope = tx.scope();
        let total_staged_content: u64 = parts
            .all_parts()
            .iter()
            .try_fold(0u64, |acc, p| acc.checked_add(p.content_bytes))
            .ok_or_else(|| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
        let bucket = ByteBucket::from_bytes(total_staged_content);

        let _span = tracing::info_span!(
            "blob.finalize",
            tenant_id = scope.tenant_id.0.as_u128(),
            workspace_id = scope.workspace_id.0.as_u128(),
            doc_id = parts.item_id.0.as_u128(),
            region = scope.region.as_str(),
            op_id = parts.op_id.0.as_u128(),
        )
        .entered();

        if tx.role() != DriveDbRole::App {
            tracing::warn!(
                name: "blob.finalize",
                byte_bucket = bucket.as_str(),
                dedup = false,
                outcome = "denied",
                reason = DriveErrorCode::Forbidden.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }

        // Validate restore/kind invariant before locking.
        if (parts.kind == VersionKind::Restore) != parts.restored_from.is_some() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // Validate purpose alignment for the 4 version blob slots.
        if parts.original.purpose != BlobPurpose::Original
            || parts.snapshot.purpose != BlobPurpose::Snapshot
            || parts.manifest.purpose != BlobPurpose::Manifest
            || parts.projection.purpose != BlobPurpose::Projection
        {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // 1. Lock workspace first, then upload, then target item.
        let _ws = tx.backend().lock_workspace(scope)?;
        let Some(upload) = tx.backend().get_upload_for_update(scope, parts.op_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        let locked_items = tx.backend().lock_items_sorted(scope, &[parts.item_id])?;
        let Some(item) = locked_items.into_iter().next() else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };

        // 2. Fresh authorization and live path check under lock (even before replay!).
        if !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        if !self
            .authorizer
            .can_edit_in(tx.backend(), scope, parts.actor_id, &item)
        {
            let code = if self
                .authorizer
                .can_read_in(tx.backend(), scope, parts.actor_id, &item)
            {
                DriveErrorCode::Forbidden
            } else {
                DriveErrorCode::NotFound
            };
            tracing::warn!(
                name: "blob.finalize",
                byte_bucket = bucket.as_str(),
                dedup = false,
                outcome = "denied",
                reason = code.as_str()
            );
            return Err(DriveError::new(code));
        }
        if item.kind.is_folder() {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }

        // 3. Verify actor and item binding against the upload lease.
        if upload.actor_id != parts.actor_id || upload.item_id != parts.item_id {
            return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
        }

        // 4. Handle idempotent replay if already committed.
        if upload.state == UploadState::Committed {
            if let Some(existing) = tx.backend().find_version_by_op(scope, parts.op_id)? {
                let same_parts = existing.item_id == parts.item_id
                    && existing.author_id == parts.actor_id
                    && existing.kind == parts.kind
                    && existing.restored_from == parts.restored_from
                    && existing.original == parts.original.blob_id
                    && existing.snapshot == parts.snapshot.blob_id
                    && existing.manifest == parts.manifest.blob_id
                    && existing.projection == parts.projection.blob_id;
                if same_parts {
                    tracing::info!(
                        name: "blob.finalize",
                        byte_bucket = bucket.as_str(),
                        dedup = true,
                        outcome = DriveOutcome::Replayed.as_str()
                    );
                    return Ok(CommitUploadResponse {
                        version_id: existing.version_id,
                        seq: existing.seq,
                        revision: item.revision,
                    });
                }
            }
            tracing::warn!(
                name: "blob.finalize",
                byte_bucket = bucket.as_str(),
                dedup = false,
                outcome = "rejected",
                reason = DriveErrorCode::IdempotencyConflict.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::IdempotencyConflict));
        }

        // 5. Verify open lease, expiry, expected head and staged size within reservation.
        let now = self.clock.now();
        if upload.state != UploadState::Open || now > upload.expires_at {
            return Err(DriveError::new(DriveErrorCode::UploadExpired));
        }
        if item.head_id != parts.expected_head {
            tracing::warn!(
                name: "blob.finalize",
                byte_bucket = bucket.as_str(),
                dedup = false,
                outcome = "rejected",
                reason = DriveErrorCode::RevisionConflict.as_str()
            );
            return Err(DriveError::new(DriveErrorCode::RevisionConflict));
        }

        // The item row is the only source of the mode. Bytes staged for the other mode are
        // refused here, and the database refuses them again through the mode keys.
        if parts
            .all_parts()
            .iter()
            .any(|part| part.dek_id.is_none() != item.vault)
        {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }

        // 6. Insert unique ready blobs once; reject blobs currently undergoing GC.
        // Storage durability and digest verification happen during `stage` / `verify_staged`
        // outside the database quota lock.
        let mut unique_parts: BTreeMap<BlobId, &StagedBlob> = BTreeMap::new();
        for part in parts.all_parts() {
            unique_parts.entry(part.blob_id).or_insert(part);
        }

        let mut newly_charged_bytes: i64 = 0;
        let mut new_overhead: u64 = 0;
        let mut any_dedup = false;

        for (blob_id, staged) in unique_parts {
            if let Some(existing) = tx.backend().get_blob(scope, blob_id)? {
                // Reject reusing a blob currently undergoing asynchronous GC.
                // Keep `blob_deleting` in internal telemetry only; return generic retryable 503
                // (`unavailable`) externally so callers never get a dedup/GC-state oracle.
                if existing.state == BlobState::Deleting {
                    tracing::warn!(
                        name: "blob.finalize",
                        byte_bucket = bucket.as_str(),
                        dedup = false,
                        outcome = "rejected",
                        reason = DriveErrorCode::BlobDeleting.as_str()
                    );
                    return Err(DriveError::new(DriveErrorCode::Unavailable));
                }
                // A deduplicated blob serves only items of its own mode.
                if existing.purpose != staged.purpose || existing.vault != item.vault {
                    return Err(DriveError::new(DriveErrorCode::Conflict));
                }
                any_dedup = true;
            } else {
                let size_i64 = i64::try_from(staged.content_bytes)
                    .map_err(|_| DriveError::new(DriveErrorCode::PayloadTooLarge))?;
                let row = BlobRow {
                    blob_id: staged.blob_id,
                    object_id: staged.object_id,
                    item_id: item.item_id,
                    vault: item.vault,
                    dek_id: staged.dek_id,
                    key_version: staged.key_version,
                    salt: staged.salt,
                    purpose: staged.purpose,
                    object_version: staged.object_version,
                    storage_mac: staged.storage_mac,
                    size_bytes: size_i64,
                    state: BlobState::Ready,
                    schema_ver: MKS1_SCHEMA_VER as i16,
                    sealed_digest: staged.sealed_digest,
                };
                let inserted = tx.backend().insert_blob_ready(scope, &row)?;
                if inserted {
                    newly_charged_bytes = newly_charged_bytes
                        .checked_add(size_i64)
                        .ok_or_else(|| DriveError::new(DriveErrorCode::QuotaExceeded))?;
                    new_overhead = new_overhead.saturating_add(staged.encryption_overhead_bytes);
                } else {
                    any_dedup = true;
                }
            }
        }

        // Only bytes stored by this commit are charged against what is left of the
        // reservation. A Standard original was already stored, and moved from the
        // reservation to used bytes, when quarantine published it.
        if newly_charged_bytes > upload.reserved {
            return Err(DriveError::new(DriveErrorCode::QuotaExceeded));
        }

        // 7. Charge ONLY newly stored content bytes and release the ENTIRE reservation atomically.
        tx.backend()
            .adjust_workspace_counters(scope, newly_charged_bytes, -upload.reserved)?;

        // 8. Append immutable version, advance head_id and mark upload committed.
        let new_ver = NewVersionRow {
            item_id: parts.item_id,
            version_id: parts.version_id,
            parent_version: item.head_id,
            restored_from: parts.restored_from,
            author_id: parts.actor_id,
            op_id: parts.op_id,
            // An upload cannot attest to a collaboration log position.
            frontier: Vec::new(),
            kind: parts.kind,
            original: parts.original.blob_id,
            snapshot: parts.snapshot.blob_id,
            manifest: parts.manifest.blob_id,
            projection: parts.projection.blob_id,
        };
        let (seq, revision) = tx
            .backend()
            .insert_version_and_advance_head(scope, &new_ver)?;
        tx.backend().mark_upload_committed(scope, parts.op_id)?;

        // 9. Queue encrypted indexing event for Standard items ONLY; Vault never enters server indexing.
        let event_bytes: [u8; 16] = maktab_crypto::random_array(self.rng.as_ref())
            .map_err(|_| DriveErrorCode::Unavailable)?;
        let event_id = EventId(Uuid::from_bytes(event_bytes));
        let topic = if item.vault {
            "drive.vault.version_committed"
        } else {
            "drive.index.version"
        };
        let dedupe = self
            .keys
            .compute_request_mac(
                topic,
                &[
                    parts.item_id.0.as_bytes(),
                    parts.version_id.0.as_bytes(),
                    &revision.0.to_be_bytes(),
                ],
            )
            .as_bytes()
            .to_vec();
        let payload = serde_json::json!({
            "item_id": parts.item_id.0,
            "version_id": parts.version_id.0,
            "revision": revision.0,
            "vault": item.vault,
        })
        .to_string();
        let payload_cipher = self
            .keys
            .seal_outbox_payload(self.rng.as_ref(), topic, event_id, payload.as_bytes())
            .map_err(|_| DriveErrorCode::Unavailable)?;
        tx.backend().enqueue_outbox(
            scope,
            &OutboxInsert {
                event_id,
                topic: String::from(topic),
                dedupe,
                payload_cipher,
                due_at: now,
            },
        )?;

        if new_overhead > 0 {
            self.encryption_overhead_bytes
                .fetch_add(new_overhead, Ordering::Relaxed);
        }

        tracing::info!(
            name: "blob.finalize",
            byte_bucket = bucket.as_str(),
            dedup = any_dedup,
            outcome = DriveOutcome::Finalized.as_str()
        );

        Ok(CommitUploadResponse {
            version_id: parts.version_id,
            seq,
            revision,
        })
    }

    /// Read and authenticate a version's blob through the online gateway, verifying live
    /// read authorization, live item path, exact MKS1 envelope context and AES-GCM tags.
    pub fn read_version_blob(
        &self,
        tx: &mut ScopedTx<'_>,
        actor_id: ActorId,
        item_id: ItemId,
        version_id: VersionId,
        purpose: BlobPurpose,
    ) -> Result<SecretBytes, DriveError> {
        let scope = tx.scope();
        let Some(item) = tx.backend().get_item(scope, item_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if !tx.backend().is_item_live(scope, item.item_id)?
            || !self
                .authorizer
                .can_read_in(tx.backend(), scope, actor_id, &item)
        {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        // The organization ceiling bounds every authorizer, not only the ACL resolver
        // (which also caps the role by it): no READ in the ceiling, no read.
        if !tx
            .backend()
            .get_workspace(scope)?
            .ceiling
            .contains(maktab_protocol::acl::Permissions::READ)
        {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let Some(version) = tx.backend().get_version(scope, item_id, version_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        let blob_id = match purpose {
            BlobPurpose::Original => version.original,
            BlobPurpose::Snapshot => version.snapshot,
            BlobPurpose::Manifest => version.manifest,
            BlobPurpose::Projection => version.projection,
            _ => return Err(DriveError::new(DriveErrorCode::InvalidInput)),
        };
        let Some(blob) = tx.backend().get_blob(scope, blob_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if blob.purpose != purpose {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        let obj_key = self.keys.storage_object_key(&blob.storage_mac);
        let sealed = self.storage.get(&obj_key)?;
        if self.keys.compute_storage_mac(&sealed) != blob.storage_mac {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        // The blob row and the item row must agree on the mode.
        if blob.vault != item.vault {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        if blob.vault {
            // Client ciphertext, returned as stored. There is no server key to open it.
            let ciphertext = open_vault_frame(blob.purpose, blob.object_id, &sealed)
                .ok_or_else(|| DriveError::new(DriveErrorCode::Conflict))?;
            if ciphertext.len() as i64 != blob.size_bytes {
                return Err(DriveError::new(DriveErrorCode::Conflict));
            }
            return Ok(SecretBytes::from_slice(ciphertext));
        }
        let (Some(dek_id), Some(_), Some(salt)) = (blob.dek_id, blob.key_version, blob.salt) else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };
        // The generation this blob was sealed under, not whichever one is active now.
        let dek = self.workspace_keys.for_blob(scope, actor_id, dek_id)?;
        let expected_ctx = BlobEnvelopeContext {
            region: scope.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            object_id: blob.object_id,
            object_version: u64::try_from(blob.object_version)
                .map_err(|_| DriveErrorCode::Conflict)?,
            purpose: blob.purpose,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id,
        };
        let plaintext = open_standard_envelope(&dek, &expected_ctx, Some(salt), &sealed)
            .map_err(|_| DriveErrorCode::Conflict)?;
        if plaintext.len() as i64 != blob.size_bytes {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        Ok(plaintext)
    }

    /// Read and authenticate a live Standard version's projection blob on behalf of the
    /// regional background indexer worker (`drive.index.version`). Rejects Vault items and
    /// non-projection purposes unconditionally.
    pub fn read_projection_for_indexer(
        &self,
        tx: &mut ScopedTx<'_>,
        item_id: ItemId,
        version_id: VersionId,
    ) -> Result<SecretBytes, DriveError> {
        if tx.role() != DriveDbRole::App {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let Some(item) = tx.backend().get_item(scope, item_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if item.vault || item.kind.is_folder() || !tx.backend().is_item_live(scope, item.item_id)? {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        }
        let Some(version) = tx.backend().get_version(scope, item_id, version_id)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        let Some(blob) = tx.backend().get_blob(scope, version.projection)? else {
            return Err(DriveError::new(DriveErrorCode::NotFound));
        };
        if blob.purpose != BlobPurpose::Projection || blob.vault {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        let obj_key = self.keys.storage_object_key(&blob.storage_mac);
        let sealed = self.storage.get(&obj_key)?;
        if self.keys.compute_storage_mac(&sealed) != blob.storage_mac {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        let (Some(dek_id), Some(_), Some(salt)) = (blob.dek_id, blob.key_version, blob.salt) else {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        };
        let dek = self.workspace_keys.for_blob(scope, item.owner_id, dek_id)?;
        let expected_ctx = BlobEnvelopeContext {
            region: scope.region,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            object_id: blob.object_id,
            object_version: u64::try_from(blob.object_version)
                .map_err(|_| DriveErrorCode::Conflict)?,
            purpose: blob.purpose,
            schema_ver: MKS1_SCHEMA_VER,
            dek_id,
        };
        let plaintext = open_standard_envelope(&dek, &expected_ctx, Some(salt), &sealed)
            .map_err(|_| DriveErrorCode::Conflict)?;
        if plaintext.len() as i64 != blob.size_bytes {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        Ok(plaintext)
    }

    /// Verify staged objects exist in regional storage with exact length and `storage_mac`
    /// BEFORE acquiring any database write lock.
    pub fn verify_staged_objects(&self, parts: &VersionParts) -> Result<(), DriveError> {
        for staged in parts.all_parts() {
            let obj_key = self.keys.storage_object_key(&staged.storage_mac);
            let stored = self.storage.get(&obj_key)?;
            if stored.len() as u64 != staged.sealed_len
                || self.keys.compute_storage_mac(&stored) != staged.storage_mac
            {
                return Err(DriveError::new(DriveErrorCode::Conflict));
            }
        }
        Ok(())
    }

    /// Delete the physical object from regional storage OUTSIDE any database write lock.
    /// Idempotent when retried after a lost deletion acknowledgement.
    pub fn delete_storage_object(&self, storage_mac: &StorageMac) -> Result<bool, DriveError> {
        let obj_key = self.keys.storage_object_key(storage_mac);
        self.storage.delete(&obj_key)
    }

    /// After physical object deletion is confirmed, remove the `deleting` blob row and
    /// free `used_bytes` strictly once under the workspace lock.
    pub fn confirm_blob_deleted(
        &self,
        tx: &mut ScopedTx<'_>,
        blob_id: BlobId,
    ) -> Result<Option<i64>, DriveError> {
        if tx.role() != DriveDbRole::Purge {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let scope = tx.scope();
        let _ws = tx.backend().lock_workspace(scope)?;
        let Some(blob) = tx.backend().get_blob(scope, blob_id)? else {
            // Already confirmed deleted on an earlier attempt.
            return Ok(None);
        };
        if blob.state != BlobState::Deleting {
            return Err(DriveError::new(DriveErrorCode::Conflict));
        }
        if self.holds.is_blob_pinned(scope, blob_id)
            || tx.backend().is_blob_referenced(scope, blob_id)?
        {
            return Err(DriveError::new(DriveErrorCode::LegalHoldActive));
        }
        tx.backend()
            .delete_deleting_blob_and_free_used(scope, blob_id)
    }

    /// Inspect live `blobs` rows and the orphan grace period to identify unreferenced physical
    /// storage keys eligible for deletion outside the database lock.
    ///
    /// Rejects `grace_period_secs < max_upload_lease_secs + ORPHAN_GRACE_SKEW_SECS` so an
    /// active upload can never race the sweeper, and never blocks on unrelated open uploads:
    /// excludes `excluded_open_keys` (in-flight staged keys belonging to open upload leases)
    /// and skips objects newer than `grace_period_secs`.
    pub fn find_orphan_storage_keys(
        &self,
        tx: &mut ScopedTx<'_>,
        grace_period_secs: u64,
        excluded_open_keys: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<String>, DriveError> {
        if tx.role() != DriveDbRole::Purge {
            return Err(DriveError::new(DriveErrorCode::Forbidden));
        }
        let min_grace = self
            .max_upload_lease_secs
            .saturating_add(ORPHAN_GRACE_SKEW_SECS);
        if grace_period_secs < min_grace {
            return Err(DriveError::new(DriveErrorCode::InvalidInput));
        }
        let scope = tx.scope();
        let active_macs: std::collections::BTreeSet<StorageMac> = tx
            .backend()
            .list_active_storage_macs(scope)?
            .into_iter()
            .collect();
        let prefix = format!("workspaces/{}/blobs/", scope.workspace_id.0);
        let cutoff = self.clock.now().minus(grace_period_secs);
        let mut orphans = Vec::new();
        for entry in self.storage.list_prefix(&prefix)? {
            if entry.created_at > cutoff {
                continue;
            }
            if excluded_open_keys.contains(&entry.key) {
                continue;
            }
            let Some(hex) = entry.key.strip_prefix(&prefix) else {
                continue;
            };
            let Some(mac) = StorageMac::from_hex(hex) else {
                continue;
            };
            if !active_macs.contains(&mac) {
                orphans.push(entry.key);
            }
        }
        Ok(orphans)
    }

    /// Delete previously identified orphan object keys outside any database lock.
    pub fn delete_orphan_keys(&self, keys: &[String]) -> Result<usize, DriveError> {
        let mut deleted = 0usize;
        for key in keys {
            if self.storage.delete(key)? {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

impl BlobStore for DriveBlobService {
    fn stage(
        &self,
        lease: &UploadLease,
        purpose: BlobPurpose,
        bytes: ByteStream,
    ) -> impl Future<Output = Result<StagedBlob, DriveError>> + Send + '_ {
        let result = self.stage_sync(lease, purpose, bytes);
        async move { result }
    }

    fn finalize(
        &self,
        tx: &mut ScopedTx<'_>,
        parts: VersionParts,
    ) -> Result<VersionId, DriveError> {
        let resp = self.finalize_version(tx, parts)?;
        Ok(resp.version_id)
    }
}
