//! Server-side immutable source import & canonical CRDT genesis publisher (`S05-01` & `S05-02`).
//!
//! 1. Requires a link to a Standard upload that passed quarantine scanning and was published
//!    as a Drive version in the SAME workspace, checked in the same transaction (`S05-02`).
//! 2. Verifies source bytes against declared length & SHA-256 under a workspace-scoped key.
//! 3. Parses in a bounded offline sandbox (`inventory_source`) and validates the manifest.
//! 4. Builds a single canonical CRDT genesis with deterministic entity UUIDs and a pinned
//!    verified native projection (checking clean byte-identical round-trip).
//! 5. Commits `(source, manifest, genesis_checkpoint, projection_digest)` atomically;
//!    refuses partial publication if any stage fails or is interrupted.

use crate::collab::crypto::{
    open_collab_payload_with_dek, seal_collab_payload, CollabPayloadKind, RoomCipherKey,
};
use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::GENESIS_PEER_ID;
use maktab_collab::open_engine;
use maktab_collab::preservation::inventory::{inventory_source, sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::manifest::manifest_digest;
use maktab_collab::preservation::projection::{build_export, plan_export, ProjectionRequest};
use maktab_collab::preservation::verify::verify_export;
use maktab_collab::semantic::SemanticDoc;
#[cfg(not(target_arch = "wasm32"))]
use maktab_crypto::OsRandom;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    ActionSource, Artifact, BlobId, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest,
    Intent, LocalOrigin, Manifest, NativeKind, Stamp, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// Redacted non-sensitive placeholder written to `collab_manifests.manifest_json` (which was
/// created `jsonb NOT NULL` in merged migration `0501_collab_genesis.sql`) while the real
/// manifest payload (which can include user-authored native ZIP part/sheet paths) is sealed
/// in `collab_manifests.encrypted_manifest` under `dek_id`.
pub const SEALED_MANIFEST_MARKER_JSON: &str = r#"{"sealed":true,"version":1}"#;

/// Parameterized SQL statements executed inside one PostgreSQL transaction by a regional
/// `GenesisStore` adapter (`0501_collab_genesis.sql` + `0803_collab_log.sql`).
pub const INSERT_COLLAB_SOURCE_SQL: &str = "\
INSERT INTO collab_sources \
    (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key, \
     source_item_id, source_version_seq, source_upload_id, source_final_ref) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
ON CONFLICT (tenant_id, workspace_id, blob_id) DO NOTHING";

pub const SELECT_COLLAB_SOURCE_SQL: &str = "\
SELECT native_kind, sha256, byte_len, storage_key, \
       source_item_id, source_version_seq, source_upload_id, source_final_ref \
  FROM collab_sources \
 WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3";

pub const INSERT_COLLAB_MANIFEST_SQL: &str = "\
INSERT INTO collab_manifests \
    (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, \
     manifest_ver, baseline_digest, manifest_json, dek_id, encrypted_manifest) \
VALUES ($1, $2, $3, $4, $5, $6, $7, ($8::text)::jsonb, $9, $10) \
ON CONFLICT (tenant_id, workspace_id, doc_id, manifest_digest) DO NOTHING";

pub const SELECT_COLLAB_MANIFEST_SQL: &str = "\
SELECT source_blob_id, manifest_ver, baseline_digest, dek_id \
  FROM collab_manifests \
 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND manifest_digest = $4";

pub const INSERT_COLLAB_GENESIS_SQL: &str = "\
INSERT INTO collab_genesis \
    (tenant_id, workspace_id, doc_id, epoch, codec, schema_ver, \
     manifest_digest, projection_digest, dek_id, checkpoint_bytes, \
     stamp_vector, stamp_frontier) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)";

pub const SELECT_COLLAB_GENESIS_SQL: &str = "\
SELECT g.codec, g.schema_ver, g.manifest_digest, g.projection_digest, \
       g.dek_id, g.checkpoint_bytes, g.stamp_vector, g.stamp_frontier, \
       m.dek_id, m.encrypted_manifest, \
       s.blob_id, s.native_kind, s.sha256, s.byte_len, s.storage_key, \
       s.source_item_id, s.source_version_seq, s.source_upload_id, s.source_final_ref \
  FROM collab_genesis g \
  JOIN collab_manifests m \
    ON m.tenant_id = g.tenant_id \
   AND m.workspace_id = g.workspace_id \
   AND m.doc_id = g.doc_id \
   AND m.manifest_digest = g.manifest_digest \
  JOIN collab_sources s \
    ON s.tenant_id = m.tenant_id \
   AND s.workspace_id = m.workspace_id \
   AND s.blob_id = m.source_blob_id \
 WHERE g.tenant_id = $1 AND g.workspace_id = $2 AND g.doc_id = $3 AND g.epoch = $4";

/// Composite document isolation key `D = (tenant_id, workspace_id, doc_id)`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GenesisScope {
    pub tenant_id: TenantId,
    pub workspace_id: WorkspaceId,
    pub doc_id: DocumentId,
}

impl GenesisScope {
    /// Workspace-scoped immutable storage key for source artifact `blob_id`.
    pub fn source_storage_key(self, blob_id: BlobId) -> String {
        format!(
            "t/{}/w/{}/b/{}",
            self.tenant_id.0, self.workspace_id.0, blob_id.0
        )
    }
}

/// Verified link to an upload that passed scanning and was published as a Drive version
/// in the same workspace (`S05-02`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublishedUploadSource {
    pub item_id: Uuid,
    pub version_seq: u64,
    pub upload_id: Uuid,
    pub final_ref: Digest,
    pub home_region: HomeRegion,
}

/// Scan/publication state of an upload tracked by [`InMemoryGenesisStore`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadScanState {
    Quarantined,
    Rejected,
    Published {
        version_seq: u64,
        final_ref: Digest,
        is_vault: bool,
        home_region: HomeRegion,
    },
}

/// Request to import immutable source bytes and publish a single canonical CRDT genesis.
pub struct GenesisImportRequest<'a> {
    pub scope: GenesisScope,
    pub actor_id: ActorId,
    pub blob_id: BlobId,
    pub published_source: PublishedUploadSource,
    pub kind: NativeKind,
    pub codec: Codec,
    pub expected_sha256: Digest,
    pub expected_bytes: u64,
    pub source_bytes: &'a [u8],
    pub budgets: SandboxBudgets,
}

/// Complete atomic genesis bundle persisted together (or not at all).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenesisCommit {
    pub scope: GenesisScope,
    pub actor_id: ActorId,
    pub published_source: PublishedUploadSource,
    pub storage_key: String,
    pub source: Artifact,
    pub source_bytes: Vec<u8>,
    pub manifest: Manifest,
    pub manifest_digest: Digest,
    pub checkpoint: Checkpoint,
    pub projection_digest: Digest,
}

/// Published immutable genesis returned to callers after atomic commit succeeds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedGenesis {
    pub scope: GenesisScope,
    pub published_source: PublishedUploadSource,
    pub storage_key: String,
    pub manifest_digest: Digest,
    pub checkpoint: Checkpoint,
    pub projection_digest: Digest,
    pub manifest: Manifest,
    pub baseline_doc: SemanticDoc,
}

/// Stage selector for chaos/fault-injection testing of interrupted genesis writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GenesisFailureStage {
    SourceWrite,
    ManifestWrite,
    CheckpointWrite,
    ProjectionWrite,
}

/// Transactional storage boundary for immutable genesis publication.
pub trait GenesisStore {
    /// Persist all four preservation artifacts atomically after checking the published
    /// scanned upload in the SAME transaction. Must leave ZERO partial rows or blobs
    /// visible if any check or write fails, and must reject overwriting an existing genesis.
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError>;

    /// Load a previously published immutable genesis for `scope` and `epoch`.
    fn load_genesis(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Result<Option<GenesisCommit>, CollabError>;
}

#[derive(Clone, Debug)]
struct StoredSealedGenesis {
    scope: GenesisScope,
    actor_id: ActorId,
    published_source: PublishedUploadSource,
    storage_key: String,
    source: Artifact,
    manifest_digest: Digest,
    manifest_dek_id: Option<KeyId>,
    encrypted_manifest: Option<Vec<u8>>,
    manifest_marker: String,
    codec: Codec,
    schema: u16,
    epoch: u32,
    stamp_vector: Vec<u8>,
    stamp_frontier: Vec<u8>,
    genesis_dek_id: Option<KeyId>,
    encrypted_checkpoint: Vec<u8>,
    projection_digest: Digest,
}

/// In-memory transactional `GenesisStore` with published-upload gating, envelope encryption
/// of both genesis checkpoint and preservation manifest, DEK rotation, and fault injection.
pub struct InMemoryGenesisStore {
    cipher_key: RoomCipherKey,
    rng: Arc<dyn SecureRandom>,
    uploads: BTreeMap<(Uuid, Uuid, Uuid, Uuid), UploadScanState>,
    item_readers: BTreeMap<(Uuid, Uuid, Uuid), std::collections::BTreeSet<ActorId>>,
    sources: BTreeMap<(Uuid, Uuid, Uuid), (Artifact, String, PublishedUploadSource)>,
    records: BTreeMap<(Uuid, Uuid, Uuid, u32), StoredSealedGenesis>,
    pub fail_stage: Option<GenesisFailureStage>,
}

impl Default for InMemoryGenesisStore {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryGenesisStore {
    pub fn new() -> Self {
        Self::with_cipher_key(RoomCipherKey::new(
            HomeRegion::MeKsa,
            KeyId(Uuid::from_u128(0xD501)),
            [0x5Au8; 32],
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_cipher_key(cipher_key: RoomCipherKey) -> Self {
        Self::with_cipher_key_and_rng(cipher_key, Arc::new(OsRandom))
    }

    #[cfg(target_arch = "wasm32")]
    pub fn with_cipher_key(cipher_key: RoomCipherKey) -> Self {
        /// Fail-closed placeholder RNG on `wasm32`: callers that seal genesis rows on
        /// `wasm32` must inject a real CSPRNG via [`Self::with_cipher_key_and_rng`].
        struct UnconfiguredWasmRandom;
        impl SecureRandom for UnconfiguredWasmRandom {
            fn generate(&self, _len: usize) -> Result<Vec<u8>, maktab_crypto::CryptoError> {
                Err(maktab_crypto::CryptoError::Random)
            }
        }
        Self::with_cipher_key_and_rng(cipher_key, Arc::new(UnconfiguredWasmRandom))
    }

    pub fn with_cipher_key_and_rng(cipher_key: RoomCipherKey, rng: Arc<dyn SecureRandom>) -> Self {
        Self {
            cipher_key,
            rng,
            uploads: BTreeMap::new(),
            item_readers: BTreeMap::new(),
            sources: BTreeMap::new(),
            records: BTreeMap::new(),
            fail_stage: None,
        }
    }

    /// Replace the active key ring (e.g., after workspace DEK rotation, retaining old DEKs).
    pub fn rotate_cipher_key(&mut self, new_key: RoomCipherKey) {
        self.cipher_key = new_key;
    }

    /// Replace the cipher key completely (without retaining prior DEKs) to test wrong-key failure.
    pub fn replace_cipher_key(&mut self, key: RoomCipherKey) {
        self.cipher_key = key;
    }

    /// Inspect raw stored bytes (encrypted checkpoint + encrypted manifest + marker) for
    /// canary-absence tests.
    pub fn raw_stored_bytes(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Option<(Vec<u8>, Vec<u8>, String)> {
        self.records
            .get(&(
                scope.tenant_id.0,
                scope.workspace_id.0,
                scope.doc_id.0,
                epoch,
            ))
            .map(|r| {
                (
                    r.encrypted_checkpoint.clone(),
                    r.encrypted_manifest.clone().unwrap_or_default(),
                    r.manifest_marker.clone(),
                )
            })
    }

    /// Test helper: tamper with the stored sealed checkpoint bytes.
    pub fn tamper_checkpoint_bytes(&mut self, scope: GenesisScope, epoch: u32) {
        if let Some(r) = self.records.get_mut(&(
            scope.tenant_id.0,
            scope.workspace_id.0,
            scope.doc_id.0,
            epoch,
        )) {
            if let Some(last) = r.encrypted_checkpoint.last_mut() {
                *last ^= 0xFF;
            }
        }
    }

    /// Test helper: tamper with the stored sealed manifest bytes.
    pub fn tamper_manifest_bytes(&mut self, scope: GenesisScope, epoch: u32) {
        if let Some(r) = self.records.get_mut(&(
            scope.tenant_id.0,
            scope.workspace_id.0,
            scope.doc_id.0,
            epoch,
        )) {
            if let Some(ref mut m) = r.encrypted_manifest {
                if let Some(last) = m.last_mut() {
                    *last ^= 0xFF;
                }
            }
        }
    }

    /// Test helper: simulate a pre-existing unsealed plaintext row (NULL `dek_id`) to prove
    /// `load_genesis` fails closed and never silently reads plaintext.
    pub fn inject_legacy_plaintext_row(
        &mut self,
        scope: GenesisScope,
        epoch: u32,
        plaintext: Vec<u8>,
    ) {
        if let Some(r) = self.records.get_mut(&(
            scope.tenant_id.0,
            scope.workspace_id.0,
            scope.doc_id.0,
            epoch,
        )) {
            r.genesis_dek_id = None;
            r.encrypted_checkpoint = plaintext;
        }
    }

    /// Test helper: transplant a sealed genesis row under a different `(doc_id, epoch)` to prove
    /// AAD binding rejects cross-doc and cross-epoch substitution.
    pub fn transplant_row(
        &mut self,
        from_scope: GenesisScope,
        from_epoch: u32,
        to_scope: GenesisScope,
        to_epoch: u32,
    ) {
        if let Some(mut row) = self
            .records
            .get(&(
                from_scope.tenant_id.0,
                from_scope.workspace_id.0,
                from_scope.doc_id.0,
                from_epoch,
            ))
            .cloned()
        {
            row.scope = to_scope;
            row.epoch = to_epoch;
            self.records.insert(
                (
                    to_scope.tenant_id.0,
                    to_scope.workspace_id.0,
                    to_scope.doc_id.0,
                    to_epoch,
                ),
                row,
            );
        }
    }

    /// Register an upload's scan/publication state in `(tenant_id, workspace_id, item_id, upload_id)`.
    pub fn register_upload(
        &mut self,
        tenant_id: TenantId,
        workspace_id: WorkspaceId,
        item_id: Uuid,
        upload_id: Uuid,
        state: UploadScanState,
    ) {
        self.uploads
            .insert((tenant_id.0, workspace_id.0, item_id, upload_id), state);
    }

    /// Restrict read access on `item_id` to an explicit set of authorized actors (simulating
    /// Drive ACL checks in-memory).
    pub fn set_item_readers(
        &mut self,
        tenant_id: TenantId,
        workspace_id: WorkspaceId,
        item_id: Uuid,
        readers: impl IntoIterator<Item = ActorId>,
    ) {
        self.item_readers.insert(
            (tenant_id.0, workspace_id.0, item_id),
            readers.into_iter().collect(),
        );
    }

    /// Convenience helper registering a clean, scanned, published Standard Drive version.
    pub fn register_published_upload(
        &mut self,
        tenant_id: TenantId,
        workspace_id: WorkspaceId,
        source: PublishedUploadSource,
    ) {
        self.register_upload(
            tenant_id,
            workspace_id,
            source.item_id,
            source.upload_id,
            UploadScanState::Published {
                version_seq: source.version_seq,
                final_ref: source.final_ref,
                is_vault: false,
                home_region: source.home_region,
            },
        );
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    pub fn source_count(&self) -> usize {
        self.sources.len()
    }
}

impl GenesisStore for InMemoryGenesisStore {
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError> {
        // Bind `collab_genesis.doc_id` strictly to `collab_sources.source_item_id`.
        if commit.scope.doc_id.0 != commit.published_source.item_id {
            return Err(CollabError::PermissionDenied);
        }
        // Check caller read permission on the source item when ACL readers are configured.
        if let Some(readers) = self.item_readers.get(&(
            commit.scope.tenant_id.0,
            commit.scope.workspace_id.0,
            commit.published_source.item_id,
        )) {
            if !readers.contains(&commit.actor_id) {
                return Err(CollabError::PermissionDenied);
            }
        }
        // S05-02 gate: require a published, scanned, non-Vault Drive version in the SAME workspace.
        let upload_key = (
            commit.scope.tenant_id.0,
            commit.scope.workspace_id.0,
            commit.published_source.item_id,
            commit.published_source.upload_id,
        );
        match self.uploads.get(&upload_key) {
            Some(UploadScanState::Published {
                version_seq,
                final_ref,
                is_vault: false,
                home_region,
            }) if *version_seq == commit.published_source.version_seq
                && *final_ref == commit.published_source.final_ref
                && *home_region == commit.published_source.home_region => {}
            _ => return Err(CollabError::PermissionDenied),
        }

        let source_key = (
            commit.scope.tenant_id.0,
            commit.scope.workspace_id.0,
            commit.source.blob.0,
        );
        if let Some((existing_art, existing_key, existing_pub)) = self.sources.get(&source_key) {
            if existing_art != &commit.source
                || existing_key != &commit.storage_key
                || existing_pub != &commit.published_source
            {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
        }
        let key = (
            commit.scope.tenant_id.0,
            commit.scope.workspace_id.0,
            commit.scope.doc_id.0,
            commit.checkpoint.at.epoch,
        );
        if self.records.contains_key(&key) {
            return Err(CollabError::StaleEpoch {
                expected: commit.checkpoint.at.epoch.saturating_add(1),
                actual: commit.checkpoint.at.epoch,
            });
        }
        // Simulate interruption at any write boundary without mutating committed storage.
        if self.fail_stage.take().is_some() {
            return Err(CollabError::StorageFailed);
        }
        let manifest_plain =
            serde_json::to_vec(&commit.manifest).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        let encrypted_manifest = seal_collab_payload(
            &self.cipher_key,
            self.rng.as_ref(),
            commit.scope.tenant_id,
            commit.scope.workspace_id,
            commit.scope.doc_id,
            1,
            1,
            CollabPayloadKind::GenesisManifest,
            &manifest_plain,
        )?;
        let encrypted_checkpoint = seal_collab_payload(
            &self.cipher_key,
            self.rng.as_ref(),
            commit.scope.tenant_id,
            commit.scope.workspace_id,
            commit.scope.doc_id,
            commit.checkpoint.at.epoch,
            1,
            CollabPayloadKind::GenesisCheckpoint,
            &commit.checkpoint.snapshot,
        )?;
        let active_dek = self.cipher_key.dek_id;
        self.sources.entry(source_key).or_insert_with(|| {
            (
                commit.source.clone(),
                commit.storage_key.clone(),
                commit.published_source,
            )
        });
        self.records.insert(
            key,
            StoredSealedGenesis {
                scope: commit.scope,
                actor_id: commit.actor_id,
                published_source: commit.published_source,
                storage_key: commit.storage_key,
                source: commit.source,
                manifest_digest: commit.manifest_digest,
                manifest_dek_id: Some(active_dek),
                encrypted_manifest: Some(encrypted_manifest),
                manifest_marker: String::from(SEALED_MANIFEST_MARKER_JSON),
                codec: commit.checkpoint.at.codec,
                schema: commit.checkpoint.at.schema,
                epoch: commit.checkpoint.at.epoch,
                stamp_vector: commit.checkpoint.at.vector,
                stamp_frontier: commit.checkpoint.at.frontier,
                genesis_dek_id: Some(active_dek),
                encrypted_checkpoint,
                projection_digest: commit.projection_digest,
            },
        );
        Ok(())
    }

    fn load_genesis(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Result<Option<GenesisCommit>, CollabError> {
        let Some(row) = self.records.get(&(
            scope.tenant_id.0,
            scope.workspace_id.0,
            scope.doc_id.0,
            epoch,
        )) else {
            return Ok(None);
        };
        // Fail closed on any pre-existing unsealed/plaintext row (never read silently).
        let genesis_dek = row.genesis_dek_id.ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        })?;
        let manifest_dek = row.manifest_dek_id.ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        })?;
        let enc_manifest = row
            .encrypted_manifest
            .as_deref()
            .ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            })?;
        let snapshot = open_collab_payload_with_dek(
            &self.cipher_key,
            genesis_dek,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            epoch,
            1,
            CollabPayloadKind::GenesisCheckpoint,
            &row.encrypted_checkpoint,
        )?;
        let manifest_bytes = open_collab_payload_with_dek(
            &self.cipher_key,
            manifest_dek,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            1,
            1,
            CollabPayloadKind::GenesisManifest,
            enc_manifest,
        )?;
        let manifest: Manifest =
            serde_json::from_slice(&manifest_bytes).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        if manifest_digest(&manifest) != row.manifest_digest {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }
        Ok(Some(GenesisCommit {
            scope: row.scope,
            actor_id: row.actor_id,
            published_source: row.published_source,
            storage_key: row.storage_key.clone(),
            source: row.source.clone(),
            source_bytes: Vec::new(),
            manifest,
            manifest_digest: row.manifest_digest,
            checkpoint: Checkpoint {
                at: Stamp {
                    codec: row.codec,
                    schema: row.schema,
                    epoch: row.epoch,
                    vector: row.stamp_vector.clone(),
                    frontier: row.stamp_frontier.clone(),
                },
                snapshot,
                pending: None,
                manifest: row.manifest_digest,
            },
            projection_digest: row.projection_digest,
        }))
    }
}

/// Orchestrates sandboxed source verification, canonical CRDT genesis creation, clean
/// native projection verification, and atomic persistence.
pub struct GenesisService<S: GenesisStore> {
    store: S,
    caps: EngineCapabilities,
}

impl<S: GenesisStore> GenesisService<S> {
    pub fn new(store: S, caps: EngineCapabilities) -> Self {
        Self { store, caps }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Verify, inventory, build CRDT genesis + pinned projection, verify clean export,
    /// and publish atomically. Any failure aborts before publication.
    pub fn import_source(
        &mut self,
        req: GenesisImportRequest<'_>,
    ) -> Result<PublishedGenesis, CollabError> {
        if req.source_bytes.is_empty() {
            emit_genesis(req.codec, 0, "rejected", "missing_source");
            return Err(CollabError::MissingSource);
        }
        if req.source_bytes.len() as u64 != req.expected_bytes
            || sha256_bytes(req.source_bytes) != req.expected_sha256
        {
            emit_genesis(req.codec, 0, "rejected", "corrupt_input");
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }
        if req.published_source.version_seq == 0
            || req.scope.doc_id.0 != req.published_source.item_id
        {
            emit_genesis(req.codec, 0, "rejected", "permission_denied");
            return Err(CollabError::PermissionDenied);
        }

        let inv = match inventory_source(
            req.scope.doc_id,
            req.blob_id,
            req.kind,
            req.source_bytes,
            req.budgets,
        ) {
            Ok(inv) => inv,
            Err(err) => {
                emit_genesis(req.codec, 0, "rejected", err.code().as_str());
                return Err(err);
            }
        };

        let m_digest = manifest_digest(&inv.manifest);

        // Build canonical CRDT genesis using the reserved GENESIS_PEER_ID and deterministic UUIDs.
        let genesis_peer = GENESIS_PEER_ID;
        let mut engine = match open_engine(
            EngineConfig {
                doc_id: req.scope.doc_id,
                codec: req.codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: genesis_peer,
                manifest: m_digest,
            },
            self.caps,
        ) {
            Ok(eng) => eng,
            Err(err) => {
                emit_genesis(req.codec, 0, "rejected", err.code().as_str());
                return Err(err);
            }
        };

        let import_origin = LocalOrigin {
            doc_id: req.scope.doc_id,
            account_id: req.actor_id,
            peer: genesis_peer,
            action_group: Uuid::nil(),
            source: ActionSource::Import,
            role: DocumentRole::Owner,
        };

        // Batch all genesis nodes (parents before children) and text runs into ONE single
        // Compound transaction to avoid O(N^2) genesis construction.
        let mut nodes: Vec<_> = inv.baseline_doc.nodes.values().cloned().collect();
        let node_depth = |id: maktab_protocol::collab::EntityId| -> usize {
            let mut depth = 0usize;
            let mut cur = inv.baseline_doc.nodes.get(&id).and_then(|n| n.parent);
            while let Some(p) = cur {
                depth += 1;
                if depth > inv.baseline_doc.nodes.len() {
                    break;
                }
                cur = inv.baseline_doc.nodes.get(&p).and_then(|n| n.parent);
            }
            depth
        };
        nodes.sort_by_key(|n| (node_depth(n.id), n.order, n.id));

        let mut ops = Vec::with_capacity(nodes.len() + inv.baseline_doc.texts.len());
        for node in nodes {
            ops.push(Intent::CreateNode {
                id: node.id,
                parent: node.parent,
                index: Some(node.order),
                node_kind: node.node_kind,
                attrs: node.attrs,
            });
        }
        for (entity_id, runs) in &inv.baseline_doc.texts {
            let mut text = String::new();
            for run in runs {
                text.push_str(&run.text);
            }
            if !text.is_empty() {
                ops.push(Intent::TextInsert {
                    target: *entity_id,
                    pos: 0,
                    text,
                });
            }
        }
        if !ops.is_empty() {
            engine.transact(import_origin, Intent::Compound(ops))?;
        }

        let projected = engine.project()?;
        let projection_digest = projected.canonical_digest();
        if projection_digest != inv.manifest.baseline {
            emit_genesis(req.codec, 0, "rejected", "unsafe_projection");
            return Err(CollabError::UnsafeProjection { reasons: vec![] });
        }

        // Verify clean original export before publishing genesis.
        let proj_req = ProjectionRequest {
            doc_id: req.scope.doc_id,
            source_bytes: req.source_bytes,
            manifest: &inv.manifest,
            baseline_doc: &inv.baseline_doc,
            current_doc: &projected,
            codec: req.codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
        };
        let plan = plan_export(&proj_req)?;
        let clean_bytes = build_export(&proj_req, &plan)?;
        verify_export(&proj_req, &plan, &clean_bytes)?;

        let checkpoint = engine.checkpoint(Cut::Full)?;
        if checkpoint.pending.is_some() {
            emit_genesis(req.codec, 1, "rejected", "missing_base");
            return Err(CollabError::MissingBase);
        }

        let storage_key = req.scope.source_storage_key(req.blob_id);
        let commit = GenesisCommit {
            scope: req.scope,
            actor_id: req.actor_id,
            published_source: req.published_source,
            storage_key: storage_key.clone(),
            source: inv.manifest.source.clone(),
            source_bytes: req.source_bytes.to_vec(),
            manifest: inv.manifest.clone(),
            manifest_digest: m_digest,
            checkpoint: checkpoint.clone(),
            projection_digest,
        };

        if let Err(err) = self.store.commit_genesis_atomic(commit) {
            emit_genesis(req.codec, 0, "rejected", err.code().as_str());
            return Err(err);
        }

        emit_genesis(req.codec, 0, "genesis_committed", "none");

        Ok(PublishedGenesis {
            scope: req.scope,
            published_source: req.published_source,
            storage_key,
            manifest_digest: m_digest,
            checkpoint,
            projection_digest,
            manifest: inv.manifest,
            baseline_doc: inv.baseline_doc,
        })
    }
}

fn emit_genesis(codec: Codec, pending_count: u64, outcome: &'static str, reason: &'static str) {
    tracing::info!(
        name: "collab.genesis",
        codec = codec.as_str(),
        schema = u64::from(COLLAB_SCHEMA_VERSION),
        epoch = 1u64,
        pending_count = pending_count,
        changed_parts = 0u64,
        outcome = outcome,
        reason = reason,
    );
}
