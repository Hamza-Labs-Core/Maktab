//! Immutable encrypted checkpoint object store, authenticated same-region download
//! validation, and verified checkpoint fallback (`S05-02`).
//!
//! Checkpoints are NEVER referenced by bearer URLs in wire frames. Clients fetch them via
//! an authenticated same-region streaming endpoint keyed by `checkpoint_id`, verifying
//! scope, codec, epoch, size, digest, and manifest before atomic installation.
//!
//! If the latest checkpoint blob is corrupt or missing, room startup falls back to the
//! previous verified checkpoint + tail, or fails closed — NEVER opens an empty room.

use crate::collab::crypto::{
    open_collab_payload_with_dek, seal_collab_payload, sha256_digest, CollabPayloadKind,
    RoomCipherKey,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    Checkpoint, Codec, CollabError, CorruptInputCode, Digest, PeerId, Stamp, WireErrorCode,
};
use maktab_protocol::{DocumentId, HomeRegion, KeyId, TenantId, WorkspaceId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Composite document scope `D = (tenant_id, workspace_id, doc_id)`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RoomScope {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
    pub region: HomeRegion,
}

/// Lifecycle state of one durable checkpoint record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointStatus {
    Staged,
    Verified,
    Archived,
    Superseded,
}

impl CheckpointStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Verified => "verified",
            Self::Archived => "archived",
            Self::Superseded => "superseded",
        }
    }
}

/// Cut kind recorded for a checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointCutKind {
    Full,
    Shallow,
}

impl CheckpointCutKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Shallow => "shallow",
        }
    }
}

/// Durable checkpoint metadata row (`collab_checkpoints`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointRecord {
    pub checkpoint_id: Uuid,
    pub epoch: u32,
    pub at_lsn: u64,
    pub dek_id: KeyId,
    pub stamp: Stamp,
    pub blob_handle: String,
    pub pending_blob_handle: Option<String>,
    pub manifest_digest: Digest,
    pub digest: Digest,
    pub pending_digest: Option<Digest>,
    pub byte_len: u64,
    pub peer_hwm: BTreeMap<u64, u64>,
    pub cut_kind: CheckpointCutKind,
    pub status: CheckpointStatus,
}

/// Immutable object storage boundary for encrypted collaboration checkpoints.
pub trait CheckpointBlobStore: Send + Sync {
    /// Store encrypted immutable bytes under `handle`. Overwriting an existing handle with
    /// different bytes MUST fail closed.
    fn put_immutable(&self, handle: &str, encrypted_bytes: &[u8]) -> Result<(), CollabError>;

    /// Read back stored encrypted bytes for `handle`.
    fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, CollabError>;

    /// Delete an unreferenced/staged blob during garbage collection.
    fn delete_staged(&self, handle: &str) -> Result<(), CollabError>;
}

/// In-memory immutable checkpoint blob store with fault/corruption injection for chaos tests.
/// Clones share the same underlying [`Arc`] storage so room restart tests observe the exact
/// persisted blobs and injected corruptions.
#[derive(Clone, Default)]
pub struct InMemoryCheckpointBlobStore {
    blobs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    fail_next_put: Arc<Mutex<bool>>,
}

impl InMemoryCheckpointBlobStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fail_next_put(&self, fail: bool) {
        *self.fail_next_put.lock().unwrap_or_else(|e| e.into_inner()) = fail;
    }

    /// Test helper: corrupt a stored blob in place to simulate silent storage corruption.
    pub fn corrupt_blob(&self, handle: &str) {
        let mut guard = self.blobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bytes) = guard.get_mut(handle) {
            if let Some(last) = bytes.last_mut() {
                *last ^= 0xff;
            }
        }
    }

    /// Test helper: remove a blob to simulate missing object storage data.
    pub fn drop_blob(&self, handle: &str) {
        let mut guard = self.blobs.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(handle);
    }

    pub fn blob_count(&self) -> usize {
        self.blobs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl CheckpointBlobStore for InMemoryCheckpointBlobStore {
    fn put_immutable(&self, handle: &str, encrypted_bytes: &[u8]) -> Result<(), CollabError> {
        {
            let mut fail = self.fail_next_put.lock().unwrap_or_else(|e| e.into_inner());
            if *fail {
                *fail = false;
                return Err(CollabError::StorageFailed);
            }
        }
        let mut guard = self.blobs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(handle) {
            if existing.as_slice() != encrypted_bytes {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
            return Ok(());
        }
        guard.insert(handle.to_owned(), encrypted_bytes.to_vec());
        Ok(())
    }

    fn get(&self, handle: &str) -> Result<Option<Vec<u8>>, CollabError> {
        let guard = self.blobs.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(handle).cloned())
    }

    fn delete_staged(&self, handle: &str) -> Result<(), CollabError> {
        let mut guard = self.blobs.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(handle);
        Ok(())
    }
}

/// Build an immutable workspace-scoped object handle for a checkpoint snapshot or pending sidecar.
pub fn checkpoint_blob_handle(scope: RoomScope, checkpoint_id: Uuid, is_pending: bool) -> String {
    let suffix = if is_pending { "pending" } else { "snapshot" };
    format!(
        "collab/{}/{}/{}/{}/{}.mks1",
        scope.region.as_str(),
        scope.tenant_id.0,
        scope.workspace_id.0,
        scope.doc_id.0,
        format_args!("{checkpoint_id}-{suffix}"),
    )
}

/// Encrypt, upload, and read-back-verify a checkpoint (plus optional pending sidecar).
#[allow(clippy::too_many_arguments)]
pub fn upload_and_verify_checkpoint(
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    scope: RoomScope,
    checkpoint_id: Uuid,
    at_lsn: u64,
    cp: &Checkpoint,
    peer_hwm: BTreeMap<u64, u64>,
    cut_kind: CheckpointCutKind,
) -> Result<CheckpointRecord, CollabError> {
    let snap_handle = checkpoint_blob_handle(scope, checkpoint_id, false);
    let snap_digest = sha256_digest(&cp.snapshot);
    let sealed_snap = seal_collab_payload(
        cipher_key,
        rng,
        scope.tenant_id,
        scope.workspace_id,
        scope.doc_id,
        cp.at.epoch,
        at_lsn.max(1),
        CollabPayloadKind::CheckpointSnapshot,
        &cp.snapshot,
    )?;
    blob_store.put_immutable(&snap_handle, &sealed_snap)?;

    // Mandatory read-back verification before publishing pointer.
    let readback_snap = blob_store
        .get(&snap_handle)?
        .ok_or(CollabError::StorageFailed)?;
    let opened_snap = open_collab_payload_with_dek(
        cipher_key,
        cipher_key.dek_id,
        scope.tenant_id,
        scope.workspace_id,
        scope.doc_id,
        cp.at.epoch,
        at_lsn.max(1),
        CollabPayloadKind::CheckpointSnapshot,
        &readback_snap,
    )?;
    if sha256_digest(&opened_snap) != snap_digest || opened_snap != cp.snapshot {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        });
    }

    let (pending_handle, pending_digest) = if let Some(ref pend_bytes) = cp.pending {
        let p_handle = checkpoint_blob_handle(scope, checkpoint_id, true);
        let p_digest = sha256_digest(pend_bytes);
        let sealed_pend = seal_collab_payload(
            cipher_key,
            rng,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            cp.at.epoch,
            at_lsn.max(1),
            CollabPayloadKind::CheckpointPending,
            pend_bytes,
        )?;
        blob_store.put_immutable(&p_handle, &sealed_pend)?;
        let readback_pend = blob_store
            .get(&p_handle)?
            .ok_or(CollabError::StorageFailed)?;
        let opened_pend = open_collab_payload_with_dek(
            cipher_key,
            cipher_key.dek_id,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            cp.at.epoch,
            at_lsn.max(1),
            CollabPayloadKind::CheckpointPending,
            &readback_pend,
        )?;
        if sha256_digest(&opened_pend) != p_digest || opened_pend != *pend_bytes {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }
        (Some(p_handle), Some(p_digest))
    } else {
        (None, None)
    };

    Ok(CheckpointRecord {
        checkpoint_id,
        epoch: cp.at.epoch,
        at_lsn,
        dek_id: cipher_key.dek_id,
        stamp: cp.at.clone(),
        blob_handle: snap_handle,
        pending_blob_handle: pending_handle,
        manifest_digest: cp.manifest,
        digest: snap_digest,
        pending_digest,
        byte_len: cp.snapshot.len() as u64,
        peer_hwm,
        cut_kind,
        status: CheckpointStatus::Staged,
    })
}

/// Decrypt, digest-verify, and restore-verify a stored checkpoint record.
pub fn load_and_verify_checkpoint(
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    scope: RoomScope,
    record: &CheckpointRecord,
    expected_codec: Codec,
    expected_manifest: Digest,
    caps: EngineCapabilities,
) -> Result<Checkpoint, CollabError> {
    if record.stamp.codec != expected_codec || record.manifest_digest != expected_manifest {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        });
    }
    let sealed_snap = blob_store
        .get(&record.blob_handle)?
        .ok_or(CollabError::MissingSource)?;
    let snapshot = open_collab_payload_with_dek(
        cipher_key,
        record.dek_id,
        scope.tenant_id,
        scope.workspace_id,
        scope.doc_id,
        record.epoch,
        record.at_lsn.max(1),
        CollabPayloadKind::CheckpointSnapshot,
        &sealed_snap,
    )?;
    if snapshot.len() as u64 != record.byte_len || sha256_digest(&snapshot) != record.digest {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        });
    }

    let pending = match (&record.pending_blob_handle, record.pending_digest) {
        (Some(p_handle), Some(p_digest)) => {
            let sealed_pend = blob_store
                .get(p_handle)?
                .ok_or(CollabError::MissingSource)?;
            let opened = open_collab_payload_with_dek(
                cipher_key,
                record.dek_id,
                scope.tenant_id,
                scope.workspace_id,
                scope.doc_id,
                record.epoch,
                record.at_lsn.max(1),
                CollabPayloadKind::CheckpointPending,
                &sealed_pend,
            )?;
            if sha256_digest(&opened) != p_digest {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
            Some(opened)
        }
        (None, None) => None,
        _ => {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            });
        }
    };

    let cp = Checkpoint {
        at: record.stamp.clone(),
        snapshot,
        pending,
        manifest: record.manifest_digest,
    };

    // Restore into a fresh disposable engine to prove the checkpoint bytes are structurally valid.
    let mut verifier: Box<dyn CollabEngine> = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: record.stamp.codec,
            schema: record.stamp.schema,
            epoch: record.epoch,
            peer: PeerId(2),
            manifest: record.manifest_digest,
        },
        caps,
    )?;
    verifier.restore(&cp)?;
    Ok(cp)
}

/// Attempt to load the latest verified checkpoint; if it is corrupt or missing, fall back
/// to the previous verified checkpoint. Never returns an empty state if both fail.
#[allow(clippy::too_many_arguments)]
pub fn load_verified_with_fallback(
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    scope: RoomScope,
    latest: &CheckpointRecord,
    previous: Option<&CheckpointRecord>,
    expected_codec: Codec,
    expected_manifest: Digest,
    caps: EngineCapabilities,
) -> Result<(CheckpointRecord, Checkpoint, bool), CollabError> {
    match load_and_verify_checkpoint(
        blob_store,
        cipher_key,
        scope,
        latest,
        expected_codec,
        expected_manifest,
        caps,
    ) {
        Ok(cp) => Ok((latest.clone(), cp, false)),
        Err(first_err) => {
            tracing::warn!(
                name: "snapshot.verify",
                codec = expected_codec.as_str(),
                epoch = u64::from(latest.epoch),
                lsn = latest.at_lsn,
                outcome = "rejected",
                reason = first_err.code().as_str(),
            );
            let Some(prev) = previous else {
                return Err(first_err);
            };
            let cp = load_and_verify_checkpoint(
                blob_store,
                cipher_key,
                scope,
                prev,
                expected_codec,
                expected_manifest,
                caps,
            )?;
            Ok((prev.clone(), cp, true))
        }
    }
}

/// Regional service handler for POST /v1/mobile/documents/{id}/recovery, after
/// DPoP verification and binding the route document to the authenticated session.
/// Return an error for the entire page on any failed lookup. A missing receipt
/// means absent only after the old epoch has been fenced.
pub fn mobile_recovery_page(
    wal: &dyn super::wal::RoomWalStore,
    session: &super::admission::AuthenticatedSession,
    body: &[u8],
) -> Result<Vec<u8>, WireErrorCode> {
    use maktab_protocol::collab::{encode_frame, FrameBody, SnapshotPayload};
    use maktab_protocol::mobile::{
        RecoveryPage, RecoveryQuery, MAX_MOBILE_CHECKPOINT_BYTES, MAX_RECOVERY_PAGE_BYTES,
        RECOVERY_PAGE_SIZE,
    };
    if body.len() > MAX_RECOVERY_PAGE_BYTES {
        return Err(WireErrorCode::BudgetExceeded);
    }
    let query: RecoveryQuery =
        serde_json::from_slice(body).map_err(|_| WireErrorCode::InvalidFrame)?;
    if query.old_epoch == 0
        || query.old_epoch >= query.epoch
        || query.operations.len() > RECOVERY_PAGE_SIZE
    {
        return Err(WireErrorCode::InvalidFrame);
    }
    let scope = session.scope;
    let room = wal.load_room(scope)?.ok_or(WireErrorCode::Denied)?;
    let access = wal.check_actor_access(scope, session.actor_id, session.auth_session)?;
    if !access.allowed {
        return Err(access.deny_code.unwrap_or(WireErrorCode::Revoked));
    }
    let mut refreshed = session.clone();
    refreshed.sync_deadline(access.effective_expires_at_ms);
    super::admission::authorize_session_for_room_at(
        &refreshed,
        &room,
        !query.operations.is_empty(),
        Some(access.now_ms),
    )?;
    let id = if query.checkpoint_id.is_nil() {
        room.checkpoint_id.ok_or(WireErrorCode::Unavailable)?
    } else {
        query.checkpoint_id
    };
    // The GET serves only the current checkpoint. A racing compaction needs
    // a fresh descriptor, even when the previous checkpoint is still verified.
    if query.epoch != room.epoch || room.checkpoint_id != Some(id) {
        return Err(WireErrorCode::StaleEpoch);
    }
    let record = wal
        .load_checkpoint(scope, id)?
        .ok_or(WireErrorCode::Unavailable)?;
    if record.at_lsn != query.floor_lsn {
        return Err(WireErrorCode::StaleEpoch);
    }
    if record.byte_len > u64::from(MAX_MOBILE_CHECKPOINT_BYTES) {
        return Err(WireErrorCode::BudgetExceeded);
    }
    if record.status != CheckpointStatus::Verified
        || record.epoch != room.epoch
        || record.manifest_digest != room.manifest_digest
        || record.stamp.codec != room.codec
        || record.stamp.schema != room.schema
        || record.stamp.epoch != room.epoch
        || record.pending_digest.is_some()
    {
        return Err(WireErrorCode::CorruptCheckpoint);
    }
    let snapshot = encode_frame(
        scope.doc_id,
        room.epoch,
        1,
        &FrameBody::Snapshot(SnapshotPayload {
            checkpoint_id: id,
            at_lsn: record.at_lsn,
            stamp: record.stamp,
            digest: record.digest,
            size: record.byte_len,
            manifest: record.manifest_digest,
            pending_digest: None,
        }),
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
    let mut receipts = Vec::with_capacity(query.operations.len());
    for op in query.operations {
        receipts.push(match wal.lookup_receipt(scope, op)? {
            None => 0,
            Some(row)
                if row.actor_id == session.actor_id
                    && row.epoch == query.old_epoch
                    && row.lsn > 0 =>
            {
                row.lsn
            }
            Some(_) => return Err(WireErrorCode::Denied),
        });
    }
    let page = RecoveryPage {
        snapshot: maktab_crypto::base64url_encode(&snapshot),
        receipts,
    };
    encode_recovery_page(&page)
}

fn encode_recovery_page(
    page: &maktab_protocol::mobile::RecoveryPage,
) -> Result<Vec<u8>, WireErrorCode> {
    let response = serde_json::to_vec(page).map_err(|_| WireErrorCode::Unavailable)?;
    if response.len() > maktab_protocol::mobile::MAX_RECOVERY_PAGE_BYTES {
        return Err(WireErrorCode::BudgetExceeded);
    }
    Ok(response)
}

/// Authenticated same-region checkpoint streaming download request (keyed by `checkpoint_id`,
/// NEVER by a bearer URL).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CheckpointDownloadRequest {
    pub scope: RoomScope,
    pub request_region: HomeRegion,
    pub checkpoint_id: Uuid,
    pub expected_epoch: u32,
    pub expected_codec: Codec,
    pub expected_manifest: Digest,
    pub expected_acl_generation: u64,
    pub expected_restore_generation: Uuid,
    pub current_acl_generation: u64,
    pub current_restore_generation: Uuid,
    pub restore_fenced: bool,
    pub tile_only: bool,
}

/// Verified checkpoint payload served by the authenticated same-region streaming endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedCheckpointDownload {
    pub checkpoint_id: Uuid,
    pub at_lsn: u64,
    pub checkpoint: Checkpoint,
    pub digest: Digest,
    pub size: u64,
}

/// Serve a checkpoint download after enforcing same-region residency, active authorization,
/// non-tile-only access, restore-fence clearance, and full cryptographic/codec verification.
pub fn serve_authenticated_checkpoint_download(
    req: &CheckpointDownloadRequest,
    record: &CheckpointRecord,
    blob_store: &dyn CheckpointBlobStore,
    cipher_key: &RoomCipherKey,
    caps: EngineCapabilities,
) -> Result<VerifiedCheckpointDownload, WireErrorCode> {
    if req.request_region != req.scope.region {
        return Err(WireErrorCode::RegionMismatch);
    }
    if req.restore_fenced
        || req.tile_only
        || req.expected_acl_generation != req.current_acl_generation
        || req.expected_restore_generation != req.current_restore_generation
    {
        return Err(WireErrorCode::Revoked);
    }
    if record.checkpoint_id != req.checkpoint_id {
        return Err(WireErrorCode::CorruptCheckpoint);
    }
    if record.epoch != req.expected_epoch {
        return Err(WireErrorCode::StaleEpoch);
    }
    if record.stamp.codec != req.expected_codec {
        return Err(WireErrorCode::CodecMismatch);
    }
    if record.manifest_digest != req.expected_manifest {
        return Err(WireErrorCode::CorruptCheckpoint);
    }
    let cp = load_and_verify_checkpoint(
        blob_store,
        cipher_key,
        req.scope,
        record,
        req.expected_codec,
        req.expected_manifest,
        caps,
    )
    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

    Ok(VerifiedCheckpointDownload {
        checkpoint_id: record.checkpoint_id,
        at_lsn: record.at_lsn,
        digest: record.digest,
        size: record.byte_len,
        checkpoint: cp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::mobile::{RecoveryPage, MAX_RECOVERY_PAGE_BYTES};

    #[test]
    fn recovery_response_budget_includes_json_framing() {
        let page = RecoveryPage {
            snapshot: "a".repeat(MAX_RECOVERY_PAGE_BYTES),
            receipts: vec![],
        };
        assert_eq!(
            encode_recovery_page(&page),
            Err(WireErrorCode::BudgetExceeded)
        );
    }
}
