//! Production PostgreSQL 16 `GenesisStore` backed by `0501_collab_genesis.sql` and
//! `0502_collab_log.sql` (`S05-01` & `S05-02`).
//!
//! - Uses a `NOINHERIT` runtime login whose single membership is `maktab_collab`.
//! - Every transaction switches to `maktab_collab` (`SET_COLLAB_ROLE_SQL`), pins
//!   `search_path` to `'pg_catalog, public, pg_temp'` (`PIN_SEARCH_PATH_SQL`), and binds
//!   `maktab.tenant_id`, `maktab.workspace_id`, and `maktab.region` via parameterized
//!   `pg_catalog.set_config`.
//! - Enforces the `0502_collab_log.sql` published-upload trigger in the same transaction
//!   so an unscanned, rejected, missing, Vault, or cross-workspace upload can never
//!   produce a genesis, manifest, or source row.

use crate::collab::crypto::{
    open_collab_payload_with_dek, seal_collab_payload, CollabPayloadKind, RoomCipherKey,
};
use crate::collab::genesis::{
    GenesisCommit, GenesisScope, GenesisStore, PublishedUploadSource, INSERT_COLLAB_GENESIS_SQL,
    INSERT_COLLAB_MANIFEST_SQL, INSERT_COLLAB_SOURCE_SQL, SEALED_MANIFEST_MARKER_JSON,
    SELECT_COLLAB_GENESIS_SQL, SELECT_COLLAB_MANIFEST_SQL, SELECT_COLLAB_SOURCE_SQL,
};
use crate::db::{
    RolePosture, COLLAB_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, RUNTIME_ROLE_POSTURE_SQL,
    SET_COLLAB_ROLE_SQL,
};
use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::collab::{
    Artifact, BlobId, Checkpoint, Codec, CollabError, CorruptInputCode, Digest, Manifest,
    NativeKind, Stamp,
};
use maktab_protocol::{ActorId, HomeRegion, KeyId};
use postgres::error::SqlState;
use postgres::{Client, Transaction};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const BIND_SCOPE_GUCS_SQL: &str = "\
SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
       pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
       pg_catalog.set_config('maktab.region', $3::text, true), \
       pg_catalog.set_config('maktab.actor_id', $4::text, true)";

/// Production PostgreSQL 16 [`GenesisStore`] implementation.
///
/// Seals both `collab_genesis.checkpoint_bytes` (`CollabPayloadKind::GenesisCheckpoint`)
/// and `collab_manifests.encrypted_manifest` (`CollabPayloadKind::GenesisManifest`) under
/// the workspace's [`RoomCipherKey`], storing each row's `dek_id` so historical rows stay
/// readable across workspace data-key rotations. Pre-existing unsealed rows (NULL `dek_id`
/// or NULL `encrypted_manifest`) fail closed on read.
pub struct PostgresGenesisStore {
    client: Mutex<Client>,
    cipher_key: Mutex<RoomCipherKey>,
    rng: Arc<dyn SecureRandom>,
    fail_before_commit: AtomicBool,
    last_pg_diag: Mutex<Option<String>>,
}

impl PostgresGenesisStore {
    /// Wrap a PostgreSQL client connected as the `NOINHERIT` collaboration runtime login,
    /// using `cipher_key` (whose `region` binds the regional scope) to seal/open genesis
    /// checkpoints and preservation manifests.
    pub fn new(client: Client, cipher_key: RoomCipherKey) -> Self {
        Self {
            client: Mutex::new(client),
            cipher_key: Mutex::new(cipher_key),
            rng: Arc::new(OsRandom),
            fail_before_commit: AtomicBool::new(false),
            last_pg_diag: Mutex::new(None),
        }
    }

    /// Rotate the workspace data-encryption key ring (retaining prior DEKs for reads).
    pub fn rotate_cipher_key(&self, new_key: RoomCipherKey) {
        *self.cipher_key.lock().unwrap_or_else(|e| e.into_inner()) = new_key;
    }

    fn current_key(&self) -> RoomCipherKey {
        self.cipher_key
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the non-secret diagnostic code (SQLSTATE + stage, never row/parameter values)
    /// recorded from the most recent PostgreSQL error on this store, if any.
    pub fn last_pg_diag(&self) -> Option<String> {
        self.last_pg_diag
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn record_pg_err(
        &self,
        stage: &'static str,
        err: &postgres::Error,
        genesis_epoch: Option<u32>,
    ) -> CollabError {
        let diag = match err.as_db_error() {
            Some(db) => format!(
                "{stage}: sqlstate={} table={:?} constraint={:?}",
                db.code().code(),
                db.table(),
                db.constraint()
            ),
            None => format!(
                "{stage}: client_error={}",
                if err.is_closed() {
                    "connection_closed"
                } else {
                    "driver_error"
                }
            ),
        };
        *self.last_pg_diag.lock().unwrap_or_else(|e| e.into_inner()) = Some(diag);
        map_pg_error(err, genesis_epoch)
    }

    /// Verify that the underlying session satisfies the platform `NOINHERIT` single-service-role
    /// posture for `maktab_collab`.
    pub fn verify_role_posture(&self) -> Result<(), CollabError> {
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        let row = client
            .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&COLLAB_SERVICE_ROLE])
            .map_err(|e| map_pg_error(&e, None))?;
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

    /// Chaos test hook: simulate a connection/process interruption after inserting
    /// `collab_sources` and `collab_manifests` but before committing `collab_genesis`.
    #[doc(hidden)]
    pub fn set_fail_before_commit(&self, fail: bool) {
        self.fail_before_commit.store(fail, Ordering::SeqCst);
    }
}

fn begin_scoped_tx<'a>(
    client: &'a mut Client,
    scope: GenesisScope,
    region: HomeRegion,
    actor_id: Option<ActorId>,
) -> Result<Transaction<'a>, (&'static str, postgres::Error)> {
    let mut tx = client.transaction().map_err(|e| ("begin_tx", e))?;
    tx.execute(SET_COLLAB_ROLE_SQL, &[])
        .map_err(|e| ("set_collab_role", e))?;
    tx.execute(PIN_SEARCH_PATH_SQL, &[])
        .map_err(|e| ("pin_search_path", e))?;
    let tenant_str = scope.tenant_id.0.to_string();
    let workspace_str = scope.workspace_id.0.to_string();
    let region_str = region.as_str();
    let actor_str = actor_id.map(|a| a.0.to_string()).unwrap_or_default();
    tx.execute(
        BIND_SCOPE_GUCS_SQL,
        &[&tenant_str, &workspace_str, &region_str, &actor_str],
    )
    .map_err(|e| ("bind_gucs", e))?;
    Ok(tx)
}

fn map_pg_error(err: &postgres::Error, genesis_epoch: Option<u32>) -> CollabError {
    if let Some(db) = err.as_db_error() {
        let code = db.code().code();
        if matches!(code, "MK401" | "MK409" | "MK503") {
            return CollabError::PermissionDenied;
        }
    }
    match err.code() {
        Some(code) if *code == SqlState::INSUFFICIENT_PRIVILEGE => CollabError::PermissionDenied,
        Some(code) if *code == SqlState::UNIQUE_VIOLATION => match genesis_epoch {
            Some(epoch) => CollabError::StaleEpoch {
                expected: epoch.saturating_add(1),
                actual: epoch,
            },
            None => CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            },
        },
        Some(code)
            if *code == SqlState::CHECK_VIOLATION
                || *code == SqlState::FOREIGN_KEY_VIOLATION
                || *code == SqlState::INVALID_TEXT_REPRESENTATION
                || *code == SqlState::NOT_NULL_VIOLATION =>
        {
            CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            }
        }
        _ => CollabError::StorageFailed,
    }
}

fn to_digest(bytes: Vec<u8>) -> Result<Digest, CollabError> {
    let arr: [u8; 32] = bytes.try_into().map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::DigestMismatch,
    })?;
    Ok(Digest(arr))
}

impl GenesisStore for PostgresGenesisStore {
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError> {
        let key = self.current_key();
        if commit.published_source.home_region != key.region {
            return Err(CollabError::PermissionDenied);
        }
        let manifest_plain =
            serde_json::to_vec(&commit.manifest).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        let encrypted_manifest = seal_collab_payload(
            &key,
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
            &key,
            self.rng.as_ref(),
            commit.scope.tenant_id,
            commit.scope.workspace_id,
            commit.scope.doc_id,
            commit.checkpoint.at.epoch,
            1,
            CollabPayloadKind::GenesisCheckpoint,
            &commit.checkpoint.snapshot,
        )?;
        let active_dek_id = key.dek_id.0;
        let byte_len =
            i64::try_from(commit.source.bytes).map_err(|_| CollabError::BudgetExceeded)?;
        let version_seq_i64 = i64::try_from(commit.published_source.version_seq)
            .map_err(|_| CollabError::BudgetExceeded)?;
        let manifest_ver =
            i16::try_from(commit.manifest.version).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        let epoch_i32 =
            i32::try_from(commit.checkpoint.at.epoch).map_err(|_| CollabError::BudgetExceeded)?;
        let schema_i16 =
            i16::try_from(commit.checkpoint.at.schema).map_err(|_| CollabError::BudgetExceeded)?;

        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        let mut tx = begin_scoped_tx(&mut client, commit.scope, key.region, Some(commit.actor_id))
            .map_err(|(stage, e)| self.record_pg_err(stage, &e, None))?;

        // 1. Insert immutable source artifact; the `collab_sources_require_published_upload`
        //    trigger enforces that the source passed quarantine and was published as a Drive
        //    version in the same workspace inside this transaction.
        let inserted_source = tx
            .execute(
                INSERT_COLLAB_SOURCE_SQL,
                &[
                    &commit.scope.tenant_id.0,
                    &commit.scope.workspace_id.0,
                    &commit.source.blob.0,
                    &commit.source.kind.as_str(),
                    &commit.source.sha256.0.as_slice(),
                    &byte_len,
                    &commit.storage_key,
                    &commit.published_source.item_id,
                    &version_seq_i64,
                    &commit.published_source.upload_id,
                    &commit.published_source.final_ref.0.as_slice(),
                ],
            )
            .map_err(|e| self.record_pg_err("insert_source", &e, None))?;

        if inserted_source == 0 {
            let existing = tx
                .query_opt(
                    SELECT_COLLAB_SOURCE_SQL,
                    &[
                        &commit.scope.tenant_id.0,
                        &commit.scope.workspace_id.0,
                        &commit.source.blob.0,
                    ],
                )
                .map_err(|e| self.record_pg_err("select_source", &e, None))?
                .ok_or(CollabError::PermissionDenied)?;
            let existing_kind: String = existing.get(0);
            let existing_sha: Vec<u8> = existing.get(1);
            let existing_len: i64 = existing.get(2);
            let existing_key: String = existing.get(3);
            let existing_item: Option<Uuid> = existing.get(4);
            let existing_ver_seq: Option<i64> = existing.get(5);
            let existing_upload: Option<Uuid> = existing.get(6);
            let existing_final: Option<Vec<u8>> = existing.get(7);
            if existing_kind != commit.source.kind.as_str()
                || existing_sha.as_slice() != commit.source.sha256.0.as_slice()
                || existing_len != byte_len
                || existing_key != commit.storage_key
                || existing_item != Some(commit.published_source.item_id)
                || existing_ver_seq != Some(version_seq_i64)
                || existing_upload != Some(commit.published_source.upload_id)
                || existing_final.as_deref() != Some(commit.published_source.final_ref.0.as_slice())
            {
                let _ = tx.rollback();
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
        }

        // 2. Insert immutable sealed preservation manifest; if the exact `(doc, manifest_digest)`
        //    already exists, verify it binds the identical source, baseline digest, and has a dek_id.
        let inserted_manifest = tx
            .execute(
                INSERT_COLLAB_MANIFEST_SQL,
                &[
                    &commit.scope.tenant_id.0,
                    &commit.scope.workspace_id.0,
                    &commit.scope.doc_id.0,
                    &commit.manifest_digest.0.as_slice(),
                    &commit.source.blob.0,
                    &manifest_ver,
                    &commit.manifest.baseline.0.as_slice(),
                    &SEALED_MANIFEST_MARKER_JSON,
                    &active_dek_id,
                    &encrypted_manifest.as_slice(),
                ],
            )
            .map_err(|e| self.record_pg_err("insert_manifest", &e, None))?;

        if inserted_manifest == 0 {
            let existing = tx
                .query_opt(
                    SELECT_COLLAB_MANIFEST_SQL,
                    &[
                        &commit.scope.tenant_id.0,
                        &commit.scope.workspace_id.0,
                        &commit.scope.doc_id.0,
                        &commit.manifest_digest.0.as_slice(),
                    ],
                )
                .map_err(|e| self.record_pg_err("select_manifest", &e, None))?
                .ok_or(CollabError::PermissionDenied)?;
            let existing_blob: Uuid = existing.get(0);
            let existing_ver: i16 = existing.get(1);
            let existing_baseline: Vec<u8> = existing.get(2);
            let existing_dek: Option<Uuid> = existing.get(3);
            if existing_blob != commit.source.blob.0
                || existing_ver != manifest_ver
                || existing_baseline.as_slice() != commit.manifest.baseline.0.as_slice()
                || existing_dek.is_none()
            {
                let _ = tx.rollback();
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidManifest,
                });
            }
        }

        // Chaos hook: abort transaction before final genesis insert/commit.
        if self.fail_before_commit.swap(false, Ordering::SeqCst) {
            let _ = tx.rollback();
            return Err(CollabError::StorageFailed);
        }

        // 3. Insert immutable sealed canonical genesis checkpoint.
        tx.execute(
            INSERT_COLLAB_GENESIS_SQL,
            &[
                &commit.scope.tenant_id.0,
                &commit.scope.workspace_id.0,
                &commit.scope.doc_id.0,
                &epoch_i32,
                &commit.checkpoint.at.codec.as_str(),
                &schema_i16,
                &commit.manifest_digest.0.as_slice(),
                &commit.projection_digest.0.as_slice(),
                &active_dek_id,
                &encrypted_checkpoint.as_slice(),
                &commit.checkpoint.at.vector.as_slice(),
                &commit.checkpoint.at.frontier.as_slice(),
            ],
        )
        .map_err(|e| self.record_pg_err("insert_genesis", &e, Some(commit.checkpoint.at.epoch)))?;

        tx.commit()
            .map_err(|e| self.record_pg_err("commit_genesis", &e, None))
    }

    fn load_genesis(
        &self,
        scope: GenesisScope,
        epoch: u32,
    ) -> Result<Option<GenesisCommit>, CollabError> {
        let key = self.current_key();
        let epoch_i32 = i32::try_from(epoch).map_err(|_| CollabError::BudgetExceeded)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        let mut tx = begin_scoped_tx(&mut client, scope, key.region, None)
            .map_err(|(stage, e)| self.record_pg_err(stage, &e, None))?;

        let row_opt = tx
            .query_opt(
                SELECT_COLLAB_GENESIS_SQL,
                &[
                    &scope.tenant_id.0,
                    &scope.workspace_id.0,
                    &scope.doc_id.0,
                    &epoch_i32,
                ],
            )
            .map_err(|e| self.record_pg_err("select_genesis", &e, None))?;

        let Some(row) = row_opt else {
            tx.commit()
                .map_err(|e| self.record_pg_err("commit_load_empty", &e, None))?;
            return Ok(None);
        };

        let codec_str: String = row.get(0);
        let schema_i16: i16 = row.get(1);
        let manifest_digest = to_digest(row.get(2))?;
        let projection_digest = to_digest(row.get(3))?;
        let genesis_dek_opt: Option<Uuid> = row.get(4);
        let sealed_checkpoint: Vec<u8> = row.get(5);
        let stamp_vector: Vec<u8> = row.get(6);
        let stamp_frontier: Vec<u8> = row.get(7);
        let manifest_dek_opt: Option<Uuid> = row.get(8);
        let sealed_manifest_opt: Option<Vec<u8>> = row.get(9);
        let blob_id: Uuid = row.get(10);
        let kind_str: String = row.get(11);
        let source_sha = to_digest(row.get(12))?;
        let byte_len_i64: i64 = row.get(13);
        let storage_key: String = row.get(14);
        let source_item_id: Option<Uuid> = row.get(15);
        let source_version_seq: Option<i64> = row.get(16);
        let source_upload_id: Option<Uuid> = row.get(17);
        let source_final_ref: Option<Vec<u8>> = row.get(18);

        tx.commit().map_err(|e| map_pg_error(&e, None))?;

        // Fail closed on any pre-existing unsealed/plaintext row (never read silently).
        let genesis_dek = KeyId(genesis_dek_opt.ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        })?);
        let manifest_dek = KeyId(manifest_dek_opt.ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        })?);
        let sealed_manifest = sealed_manifest_opt.ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch,
        })?;

        let snapshot = open_collab_payload_with_dek(
            &key,
            genesis_dek,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            epoch,
            1,
            CollabPayloadKind::GenesisCheckpoint,
            &sealed_checkpoint,
        )?;
        let manifest_plain = open_collab_payload_with_dek(
            &key,
            manifest_dek,
            scope.tenant_id,
            scope.workspace_id,
            scope.doc_id,
            1,
            1,
            CollabPayloadKind::GenesisManifest,
            &sealed_manifest,
        )?;

        let codec = Codec::from_code(&codec_str).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidManifest,
        })?;
        let schema = u16::try_from(schema_i16).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidManifest,
        })?;
        let kind = NativeKind::from_code(&kind_str).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidManifest,
        })?;
        let bytes = u64::try_from(byte_len_i64).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidManifest,
        })?;
        let manifest: Manifest =
            serde_json::from_slice(&manifest_plain).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        let recomputed_manifest_digest =
            maktab_collab::preservation::manifest::manifest_digest(&manifest);
        if recomputed_manifest_digest != manifest_digest {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }
        let published_source = PublishedUploadSource {
            item_id: source_item_id.ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?,
            version_seq: u64::try_from(source_version_seq.ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?)
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?,
            upload_id: source_upload_id.ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?,
            final_ref: to_digest(source_final_ref.ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?)?,
            home_region: key.region,
        };

        Ok(Some(GenesisCommit {
            scope,
            actor_id: ActorId(Uuid::nil()),
            published_source,
            storage_key,
            source: Artifact {
                blob: BlobId(blob_id),
                sha256: source_sha,
                bytes,
                kind,
            },
            // Raw source bytes reside in object storage at `storage_key`.
            source_bytes: Vec::new(),
            manifest,
            manifest_digest,
            checkpoint: Checkpoint {
                at: Stamp {
                    codec,
                    schema,
                    epoch,
                    vector: stamp_vector,
                    frontier: stamp_frontier,
                },
                snapshot,
                pending: None,
                manifest: manifest_digest,
            },
            projection_digest,
        }))
    }
}
