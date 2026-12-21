//! Server-side immutable source import & canonical CRDT genesis publisher (`S05-01`).
//!
//! 1. Verifies source bytes against declared length & SHA-256 under a workspace-scoped key.
//! 2. Parses in a bounded offline sandbox (`inventory_source`) and validates the manifest.
//! 3. Builds a single canonical CRDT genesis with deterministic entity UUIDs and a pinned
//!    verified native projection (checking clean byte-identical round-trip).
//! 4. Commits `(source, manifest, genesis_checkpoint, projection_digest)` atomically;
//!    refuses partial publication if any stage fails or is interrupted.

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::GENESIS_PEER_ID;
use maktab_collab::open_engine;
use maktab_collab::preservation::inventory::{inventory_source, sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::manifest::manifest_digest;
use maktab_collab::preservation::projection::{build_export, plan_export, ProjectionRequest};
use maktab_collab::preservation::verify::verify_export;
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    ActionSource, Artifact, BlobId, Checkpoint, Codec, CollabError, CorruptInputCode, Cut, Digest,
    Intent, LocalOrigin, Manifest, NativeKind, COLLAB_SCHEMA_VERSION,
};

/// Parameterized SQL statements executed inside one PostgreSQL transaction by a regional
/// `GenesisStore` adapter (`0501_collab_genesis.sql`).
pub const INSERT_COLLAB_SOURCE_SQL: &str = "\
INSERT INTO collab_sources \
    (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key) \
VALUES ($1, $2, $3, $4, $5, $6, $7) \
ON CONFLICT (tenant_id, workspace_id, blob_id) DO NOTHING";

pub const SELECT_COLLAB_SOURCE_SQL: &str = "\
SELECT native_kind, sha256, byte_len, storage_key \
  FROM collab_sources \
 WHERE tenant_id = $1 AND workspace_id = $2 AND blob_id = $3";

pub const INSERT_COLLAB_MANIFEST_SQL: &str = "\
INSERT INTO collab_manifests \
    (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, \
     manifest_ver, baseline_digest, manifest_json) \
VALUES ($1, $2, $3, $4, $5, $6, $7, ($8::text)::jsonb) \
ON CONFLICT (tenant_id, workspace_id, doc_id, manifest_digest) DO NOTHING";

pub const SELECT_COLLAB_MANIFEST_SQL: &str = "\
SELECT source_blob_id, manifest_ver, baseline_digest \
  FROM collab_manifests \
 WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND manifest_digest = $4";

pub const INSERT_COLLAB_GENESIS_SQL: &str = "\
INSERT INTO collab_genesis \
    (tenant_id, workspace_id, doc_id, epoch, codec, schema_ver, \
     manifest_digest, projection_digest, checkpoint_bytes, \
     stamp_vector, stamp_frontier) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)";

pub const SELECT_COLLAB_GENESIS_SQL: &str = "\
SELECT g.codec, g.schema_ver, g.manifest_digest, g.projection_digest, \
       g.checkpoint_bytes, g.stamp_vector, g.stamp_frontier, \
       m.manifest_json::text, \
       s.blob_id, s.native_kind, s.sha256, s.byte_len, s.storage_key \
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
use maktab_protocol::{ActorId, DocumentId, DocumentRole, TenantId, WorkspaceId};
use std::collections::BTreeMap;
use uuid::Uuid;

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

/// Request to import immutable source bytes and publish a single canonical CRDT genesis.
pub struct GenesisImportRequest<'a> {
    pub scope: GenesisScope,
    pub actor_id: ActorId,
    pub blob_id: BlobId,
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
    /// Persist all four preservation artifacts atomically. Must leave ZERO partial rows or
    /// blobs visible if any stage fails, and must reject overwriting an existing genesis.
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError>;

    /// Load a previously published immutable genesis for `scope` and `epoch`.
    fn load_genesis(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Result<Option<GenesisCommit>, CollabError>;
}

/// In-memory transactional `GenesisStore` with fault injection for chaos testing.
#[derive(Debug, Default)]
pub struct InMemoryGenesisStore {
    sources: BTreeMap<(Uuid, Uuid, Uuid), (Artifact, String)>,
    records: BTreeMap<(Uuid, Uuid, Uuid, u32), GenesisCommit>,
    pub fail_stage: Option<GenesisFailureStage>,
}

impl InMemoryGenesisStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }
}

impl GenesisStore for InMemoryGenesisStore {
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError> {
        let source_key = (
            commit.scope.tenant_id.0,
            commit.scope.workspace_id.0,
            commit.source.blob.0,
        );
        if let Some((existing_art, existing_key)) = self.sources.get(&source_key) {
            if existing_art != &commit.source || existing_key != &commit.storage_key {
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
        self.sources
            .entry(source_key)
            .or_insert_with(|| (commit.source.clone(), commit.storage_key.clone()));
        self.records.insert(key, commit);
        Ok(())
    }

    fn load_genesis(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Result<Option<GenesisCommit>, CollabError> {
        Ok(self
            .records
            .get(&(
                scope.tenant_id.0,
                scope.workspace_id.0,
                scope.doc_id.0,
                epoch,
            ))
            .cloned())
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
