//! Authenticated envelope encryption for collaboration WAL rows, outbox events, and
//! checkpoints (`S05-02`).
//!
//! Wraps `maktab_crypto::envelope` (`MKS1` HKDF-SHA256 + AES-256-GCM) so every stored
//! update, intent, outbox event, and checkpoint is bound to
//! `D = (tenant_id, workspace_id, doc_id)`, `home_region`, `dek_id`, `epoch`, `purpose`,
//! and monotonic sequence (`lsn` or checkpoint counter). No plaintext document bytes ever
//! enter PostgreSQL or checkpoint object storage.
//!
//! Key material is held in [`Zeroizing`] buffers (matching the rest of `maktab-server`) and
//! supports workspace data-key rotation: new writes always seal under the active `dek_id`,
//! while historical WAL rows, outbox events, and checkpoints open under their recorded
//! `dek_id` from the retained key set.

use maktab_crypto::envelope::{open, seal, StandardContext};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{CollabError, CorruptInputCode, Digest};
use maktab_protocol::objects::{ObjectScope, Purpose, SALT_BYTES, STANDARD_SCHEMA_VER};
use maktab_protocol::{DocumentId, HomeRegion, KeyId, ObjectId, TenantId, WorkspaceId};
use std::collections::BTreeMap;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Workspace-scoped encryption key material for one regional collaboration room, holding
/// an active DEK in zeroizing memory plus any retained historical DEKs needed to read
/// rows written prior to a workspace data-key rotation.
#[derive(Clone)]
pub struct RoomCipherKey {
    pub region: HomeRegion,
    pub dek_id: KeyId,
    dek: Zeroizing<[u8; 32]>,
    retained: BTreeMap<KeyId, Zeroizing<[u8; 32]>>,
}

impl RoomCipherKey {
    /// Construct a room cipher key with a single active DEK wrapped in [`Zeroizing`].
    pub fn new(region: HomeRegion, dek_id: KeyId, dek: [u8; 32]) -> Self {
        Self {
            region,
            dek_id,
            dek: Zeroizing::new(dek),
            retained: BTreeMap::new(),
        }
    }

    /// Return a rotated key ring whose active key is `(new_dek_id, new_dek)` while retaining
    /// the prior active key (and any previously retained keys) for reading existing rows.
    pub fn rotate(&self, new_dek_id: KeyId, new_dek: [u8; 32]) -> Self {
        let mut retained = self.retained.clone();
        retained.insert(self.dek_id, self.dek.clone());
        retained.remove(&new_dek_id);
        Self {
            region: self.region,
            dek_id: new_dek_id,
            dek: Zeroizing::new(new_dek),
            retained,
        }
    }

    /// Attach a historical DEK used to decrypt pre-rotation WAL/checkpoint rows.
    pub fn with_retained(mut self, old_dek_id: KeyId, old_dek: [u8; 32]) -> Self {
        if old_dek_id != self.dek_id {
            self.retained.insert(old_dek_id, Zeroizing::new(old_dek));
        }
        self
    }

    /// Look up the zeroizing key bytes for `dek_id` (active or retained).
    pub fn key_for(&self, dek_id: KeyId) -> Option<&[u8; 32]> {
        if dek_id == self.dek_id {
            Some(&self.dek)
        } else {
            self.retained.get(&dek_id).map(|k| &**k)
        }
    }
}

impl core::fmt::Debug for RoomCipherKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RoomCipherKey")
            .field("region", &self.region)
            .field("dek_id", &self.dek_id)
            .field("dek", &"[redacted]")
            .field("retained_count", &self.retained.len())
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
    GenesisCheckpoint,
    GenesisManifest,
}

impl CollabPayloadKind {
    const fn domain_tag(self) -> &'static [u8] {
        match self {
            Self::WalIntent => b"maktab.collab.wal.intent.v1",
            Self::WalRaw => b"maktab.collab.wal.raw.v1",
            Self::OutboxEvent => b"maktab.collab.outbox.v1",
            Self::CheckpointSnapshot => b"maktab.collab.checkpoint.snapshot.v1",
            Self::CheckpointPending => b"maktab.collab.checkpoint.pending.v1",
            Self::GenesisCheckpoint => b"maktab.collab.genesis.checkpoint.v1",
            Self::GenesisManifest => b"maktab.collab.genesis.manifest.v1",
        }
    }

    const fn purpose(self) -> Purpose {
        match self {
            Self::WalIntent | Self::WalRaw | Self::OutboxEvent => Purpose::CrdtUpdate,
            Self::CheckpointSnapshot
            | Self::CheckpointPending
            | Self::GenesisCheckpoint
            | Self::GenesisManifest => Purpose::Snapshot,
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

struct PayloadContextParams {
    region: HomeRegion,
    dek_id: KeyId,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    epoch: u32,
    seq: u64,
    kind: CollabPayloadKind,
}

fn build_context(params: PayloadContextParams) -> StandardContext {
    StandardContext {
        region: params.region,
        dek_id: params.dek_id,
        scope: ObjectScope {
            tenant_id: params.tenant_id,
            workspace_id: params.workspace_id,
            object_id: derived_object_id(params.doc_id, params.epoch, params.kind),
            version: params.seq.max(1),
            purpose: params.kind.purpose(),
            schema_ver: STANDARD_SCHEMA_VER,
        },
    }
}

/// Seal `plaintext` into an authenticated `MKS1` envelope scoped to `(D, epoch, kind, seq)`
/// using the active DEK on `key`.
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
    let ctx = build_context(PayloadContextParams {
        region: key.region,
        dek_id: key.dek_id,
        tenant_id,
        workspace_id,
        doc_id,
        epoch,
        seq,
        kind,
    });
    seal(&ctx, &key.dek, &salt, plaintext).map_err(|_| CollabError::StorageFailed)
}

/// Open and authenticate an `MKS1` envelope scoped to `(D, epoch, kind, seq)` under the
/// specific `dek_id` recorded on the database row (supporting workspace DEK rotation).
#[allow(clippy::too_many_arguments)]
pub fn open_collab_payload_with_dek(
    key: &RoomCipherKey,
    dek_id: KeyId,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    epoch: u32,
    seq: u64,
    kind: CollabPayloadKind,
    sealed: &[u8],
) -> Result<Vec<u8>, CollabError> {
    let dek = key.key_for(dek_id).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::DigestMismatch,
    })?;
    let ctx = build_context(PayloadContextParams {
        region: key.region,
        dek_id,
        tenant_id,
        workspace_id,
        doc_id,
        epoch,
        seq,
        kind,
    });
    let plain = open(&ctx, dek, sealed).map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::DigestMismatch,
    })?;
    Ok(plain.to_vec())
}

/// Open and authenticate an `MKS1` envelope under `key.dek_id`.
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
    open_collab_payload_with_dek(
        key,
        key.dek_id,
        tenant_id,
        workspace_id,
        doc_id,
        epoch,
        seq,
        kind,
        sealed,
    )
}

/// Compute raw SHA-256 digest.
pub fn sha256_digest(bytes: &[u8]) -> Digest {
    Digest(maktab_crypto::sha256(bytes))
}
