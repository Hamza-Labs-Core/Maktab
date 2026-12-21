//! Authenticated envelope encryption for collaboration WAL rows, outbox events, and
//! checkpoints (`S05-02`).
//!
//! Wraps `maktab_crypto::envelope` (`MKS1` HKDF-SHA256 + AES-256-GCM) so every stored
//! update, intent, outbox event, and checkpoint is bound to
//! `D = (tenant_id, workspace_id, doc_id)`, `home_region`, `dek_id`, `epoch`, `purpose`,
//! and monotonic sequence (`lsn` or checkpoint counter). No plaintext document bytes ever
//! enter PostgreSQL or checkpoint object storage.

use maktab_crypto::envelope::{open, seal, StandardContext};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{CollabError, CorruptInputCode, Digest};
use maktab_protocol::objects::{ObjectScope, Purpose, SALT_BYTES, STANDARD_SCHEMA_VER};
use maktab_protocol::{DocumentId, HomeRegion, KeyId, ObjectId, TenantId, WorkspaceId};
use uuid::Uuid;

/// Workspace-scoped encryption key material for one regional collaboration room.
#[derive(Clone)]
pub struct RoomCipherKey {
    pub region: HomeRegion,
    pub dek_id: KeyId,
    pub dek: [u8; 32],
}

impl core::fmt::Debug for RoomCipherKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RoomCipherKey")
            .field("region", &self.region)
            .field("dek_id", &self.dek_id)
            .field("dek", &"[redacted]")
            .finish()
    }
}

/// Kind of encrypted collaboration payload, separated into distinct object IDs and purposes
/// so ciphertexts can never be substituted across roles (e.g., intent vs raw vs outbox).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollabPayloadKind {
    WalIntent,
    WalRaw,
    OutboxEvent,
    CheckpointSnapshot,
    CheckpointPending,
}

impl CollabPayloadKind {
    const fn domain_tag(self) -> &'static [u8] {
        match self {
            Self::WalIntent => b"maktab.collab.wal.intent.v1",
            Self::WalRaw => b"maktab.collab.wal.raw.v1",
            Self::OutboxEvent => b"maktab.collab.outbox.v1",
            Self::CheckpointSnapshot => b"maktab.collab.checkpoint.snapshot.v1",
            Self::CheckpointPending => b"maktab.collab.checkpoint.pending.v1",
        }
    }

    const fn purpose(self) -> Purpose {
        match self {
            Self::WalIntent | Self::WalRaw | Self::OutboxEvent => Purpose::CrdtUpdate,
            Self::CheckpointSnapshot | Self::CheckpointPending => Purpose::Snapshot,
        }
    }
}

fn derived_object_id(doc_id: DocumentId, epoch: u32, kind: CollabPayloadKind) -> ObjectId {
    let mut buf = Vec::with_capacity(kind.domain_tag().len() + 20);
    buf.extend_from_slice(kind.domain_tag());
    buf.extend_from_slice(doc_id.0.as_bytes());
    buf.extend_from_slice(&epoch.to_be_bytes());
    let digest = maktab_crypto::sha256(&buf);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    ObjectId(Uuid::from_bytes(bytes))
}

fn build_context(
    key: &RoomCipherKey,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    epoch: u32,
    seq: u64,
    kind: CollabPayloadKind,
) -> StandardContext {
    StandardContext {
        region: key.region,
        dek_id: key.dek_id,
        scope: ObjectScope {
            tenant_id,
            workspace_id,
            object_id: derived_object_id(doc_id, epoch, kind),
            version: seq.max(1),
            purpose: kind.purpose(),
            schema_ver: STANDARD_SCHEMA_VER,
        },
    }
}

/// Seal `plaintext` into an authenticated `MKS1` envelope scoped to `(D, epoch, kind, seq)`.
#[allow(clippy::too_many_arguments)]
pub fn seal_collab_payload(
    key: &RoomCipherKey,
    rng: &dyn SecureRandom,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    epoch: u32,
    seq: u64,
    kind: CollabPayloadKind,
    plaintext: &[u8],
) -> Result<Vec<u8>, CollabError> {
    let salt_vec = rng
        .generate(SALT_BYTES)
        .map_err(|_| CollabError::EntropyUnavailable)?;
    let salt: [u8; SALT_BYTES] = salt_vec
        .try_into()
        .map_err(|_| CollabError::EntropyUnavailable)?;
    let ctx = build_context(key, tenant_id, workspace_id, doc_id, epoch, seq, kind);
    seal(&ctx, &key.dek, &salt, plaintext).map_err(|_| CollabError::StorageFailed)
}

/// Open and authenticate an `MKS1` envelope scoped to `(D, epoch, kind, seq)`.
#[allow(clippy::too_many_arguments)]
pub fn open_collab_payload(
    key: &RoomCipherKey,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    epoch: u32,
    seq: u64,
    kind: CollabPayloadKind,
    sealed: &[u8],
) -> Result<Vec<u8>, CollabError> {
    let ctx = build_context(key, tenant_id, workspace_id, doc_id, epoch, seq, kind);
    let plain = open(&ctx, &key.dek, sealed).map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::DigestMismatch,
    })?;
    Ok(plain.to_vec())
}

/// Compute raw SHA-256 digest.
pub fn sha256_digest(bytes: &[u8]) -> Digest {
    Digest(maktab_crypto::sha256(bytes))
}
