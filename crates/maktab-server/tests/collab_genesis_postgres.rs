//! S05-01 PostgreSQL 16 migration, RLS, and transactional `GenesisStore` tests for
//! `0501_collab_genesis.sql`.
//!
//! Enforces the platform runtime DB login rule:
//! - Runtime login created `NOINHERIT`, member of exactly one service role (`maktab_collab`)
//!   granted `WITH INHERIT FALSE, SET TRUE`.
//! - Every transaction activates `BEGIN_COLLAB_TRANSACTION_SQL` (`SET LOCAL ROLE maktab_collab`
//!   + pinned `search_path`) plus `maktab.tenant_id` and `maktab.workspace_id`.
//! - Forced RLS isolates tenants and workspaces (`SELECT` and `WITH CHECK` `INSERT` + unset GUC);
//!   `UPDATE` and `DELETE` on immutable tables fail closed.
//! - Transactional `PostgresGenesisStore` writes all 3 tables in one transaction; an
//!   interrupted write leaves zero partial rows across `collab_sources`, `collab_manifests`,
//!   and `collab_genesis`.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI) a missing `DATABASE_URL` fails; elsewhere skipped.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::EngineCapabilities;
use maktab_collab::preservation::inventory::{sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::zip_sandbox::build_zip_archive;
use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::collab::{BlobId, Codec, CollabError, CorruptInputCode, NativeKind};
use maktab_protocol::{ActorId, DocumentId, TenantId, WorkspaceId};
use maktab_server::collab::{
    GenesisCommit, GenesisImportRequest, GenesisScope, GenesisService, GenesisStore,
    INSERT_COLLAB_GENESIS_SQL, INSERT_COLLAB_MANIFEST_SQL, INSERT_COLLAB_SOURCE_SQL,
};
use maktab_server::db::{
    RolePosture, BEGIN_COLLAB_TRANSACTION_SQL, COLLAB_SERVICE_ROLE, RUNTIME_ROLE_POSTURE_SQL,
};
use maktab_server::MIGRATIONS;
use postgres::{Client, NoTls};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

const LOGIN_ROLE: &str = "maktab_test_collab_login";

fn login_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random password");
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    })
}

fn base_database_url() -> Option<String> {
    match std::env::var("DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            if std::env::var("MAKTAB_REQUIRE_POSTGRES").ok().as_deref() == Some("1") {
                panic!("MAKTAB_REQUIRE_POSTGRES=1 requires DATABASE_URL to be set");
            }
            None
        }
    }
}

fn with_db_name(base_url: &str, db_name: &str) -> String {
    let (prefix, _) = base_url.rsplit_once('/').expect("DATABASE_URL has /dbname");
    format!("{prefix}/{db_name}")
}

fn login_url(base_url: &str, db_name: &str) -> String {
    let rest = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("postgres:// URL");
    let (_, host_and_db) = rest.split_once('@').expect("URL has credentials");
    let (host_port, _) = host_and_db.rsplit_once('/').expect("URL has /dbname");
    format!(
        "postgres://{LOGIN_ROLE}:{}@{host_port}/{db_name}",
        login_pass()
    )
}

struct TestDb {
    admin_url: String,
    db_name: String,
    collab_url: String,
}

impl TestDb {
    fn create(suffix: &str) -> Option<Self> {
        static SETUP: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = SETUP
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let base_url = base_database_url()?;
        let db_name = format!("maktab_s05_01_{suffix}");
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .unwrap();
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .unwrap();
        let db_url = with_db_name(&base_url, &db_name);
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        for migration in MIGRATIONS {
            migrator
                .batch_execute(migration.sql)
                .unwrap_or_else(|e| panic!("apply {}: {e}", migration.id));
        }
        migrator
            .batch_execute(&format!(
                "DO $$ BEGIN \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{LOGIN_ROLE}') THEN \
                         CREATE ROLE {LOGIN_ROLE} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                     END IF; \
                 END $$; \
                 ALTER ROLE {LOGIN_ROLE} NOINHERIT NOSUPERUSER NOBYPASSRLS PASSWORD '{password}'; \
                 GRANT {COLLAB_SERVICE_ROLE} TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                 GRANT USAGE ON SCHEMA public TO {COLLAB_SERVICE_ROLE};",
                password = login_pass()
            ))
            .expect("create NOINHERIT collab login role");
        let collab_url = login_url(&base_url, &db_name);
        Some(Self {
            admin_url: base_url,
            db_name,
            collab_url,
        })
    }

    fn collab(&self) -> Client {
        Client::connect(&self.collab_url, NoTls).expect("connect as NOINHERIT collab login")
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if let Ok(mut admin) = Client::connect(&self.admin_url, NoTls) {
            let _ = admin.batch_execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.db_name
            ));
        }
    }
}

/// Real PostgreSQL 16 `GenesisStore` writing all three immutable tables in one transaction.
struct PostgresGenesisStore {
    client: Client,
    fail_before_commit: bool,
}

impl PostgresGenesisStore {
    fn new(client: Client) -> Self {
        Self {
            client,
            fail_before_commit: false,
        }
    }
}

impl GenesisStore for PostgresGenesisStore {
    fn commit_genesis_atomic(&mut self, commit: GenesisCommit) -> Result<(), CollabError> {
        let manifest_json =
            serde_json::to_string(&commit.manifest).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidManifest,
            })?;
        let mut tx = self
            .client
            .transaction()
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{}'; \
             SET LOCAL maktab.workspace_id = '{}';",
            commit.scope.tenant_id.0, commit.scope.workspace_id.0
        ))
        .map_err(|_| CollabError::PermissionDenied)?;

        tx.execute(
            INSERT_COLLAB_SOURCE_SQL,
            &[
                &commit.scope.tenant_id.0,
                &commit.scope.workspace_id.0,
                &commit.source.blob.0,
                &commit.source.kind.as_str(),
                &commit.source.sha256.0.as_slice(),
                &(commit.source.bytes as i64),
                &commit.storage_key,
            ],
        )
        .map_err(|_| CollabError::StaleEpoch {
            expected: commit.checkpoint.at.epoch.saturating_add(1),
            actual: commit.checkpoint.at.epoch,
        })?;

        tx.execute(
            INSERT_COLLAB_MANIFEST_SQL,
            &[
                &commit.scope.tenant_id.0,
                &commit.scope.workspace_id.0,
                &commit.scope.doc_id.0,
                &commit.manifest_digest.0.as_slice(),
                &commit.source.blob.0,
                &(commit.manifest.version as i16),
                &commit.manifest.baseline.0.as_slice(),
                &manifest_json,
            ],
        )
        .map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidManifest,
        })?;

        // Simulate crash/interruption after writing source + manifest but before final commit.
        if self.fail_before_commit {
            self.fail_before_commit = false;
            tx.rollback().map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            })?;
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes,
            });
        }

        tx.execute(
            INSERT_COLLAB_GENESIS_SQL,
            &[
                &commit.scope.tenant_id.0,
                &commit.scope.workspace_id.0,
                &commit.scope.doc_id.0,
                &(commit.checkpoint.at.epoch as i32),
                &commit.checkpoint.at.codec.as_str(),
                &(commit.checkpoint.at.schema as i16),
                &commit.manifest_digest.0.as_slice(),
                &commit.projection_digest.0.as_slice(),
                &commit.checkpoint.snapshot.as_slice(),
                &commit.checkpoint.at.vector.as_slice(),
                &commit.checkpoint.at.frontier.as_slice(),
            ],
        )
        .map_err(|_| CollabError::StaleEpoch {
            expected: commit.checkpoint.at.epoch.saturating_add(1),
            actual: commit.checkpoint.at.epoch,
        })?;

        tx.commit().map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidUpdateBytes,
        })
    }

    fn load_genesis(&self, _scope: GenesisScope, _epoch: u32) -> Option<&GenesisCommit> {
        None
    }
}

fn sample_docx() -> Vec<u8> {
    build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        (
            "word/document.xml",
            b"<w:document><w:body><w:p><w:t>Hello</w:t></w:p></w:body></w:document>",
        ),
    ])
    .unwrap()
}

#[test]
fn collab_genesis_enforces_noinherit_posture_rls_immutability_and_atomic_txns() {
    let Some(db) = TestDb::create("rls") else {
        return;
    };
    let mut client = db.collab();

    // 0. Verify runtime login satisfies platform NOINHERIT single-service-role posture.
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&COLLAB_SERVICE_ROLE])
        .expect("query role posture");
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
        .expect("collab login role posture");

    // 1. Without `SET LOCAL ROLE maktab_collab`, NOINHERIT login cannot query collab tables.
    assert!(client
        .query("SELECT count(*) FROM collab_sources", &[])
        .is_err());

    let tenant_a = Uuid::from_u128(0x1001);
    let ws_a = Uuid::from_u128(0x2001);
    let ws_b = Uuid::from_u128(0x2002);
    let doc_a = Uuid::from_u128(0x3001);
    let blob_a = Uuid::from_u128(0x4001);
    let bytes = sample_docx();
    let sha = sha256_bytes(&bytes);
    let scope_a = GenesisScope {
        tenant_id: TenantId(tenant_a),
        workspace_id: WorkspaceId(ws_a),
        doc_id: DocumentId(doc_a),
    };

    // 2. Real Postgres `GenesisStore`: interrupted transaction leaves ZERO partial rows!
    let mut svc = GenesisService::new(
        PostgresGenesisStore::new(db.collab()),
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    );
    svc.store_mut().fail_before_commit = true;
    assert!(svc
        .import_source(GenesisImportRequest {
            scope: scope_a,
            actor_id: ActorId(Uuid::from_u128(0xAA01)),
            blob_id: BlobId(blob_a),
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: sha,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        })
        .is_err());

    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        for table in ["collab_sources", "collab_manifests", "collab_genesis"] {
            let count: i64 = tx
                .query_one(&format!("SELECT count(*) FROM {table}"), &[])
                .unwrap()
                .get(0);
            assert_eq!(count, 0, "interrupted genesis must leave 0 rows in {table}");
        }
        tx.commit().unwrap();
    }

    // 3. Clean atomic publish through `GenesisService<PostgresGenesisStore>` writes all 3 tables.
    svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    })
    .expect("atomic postgres genesis publish");

    // 4. Same workspace reads 1 row; cross-workspace reads 0 rows (with pinned search_path!).
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        let count: i64 = tx
            .query_one("SELECT count(*) FROM collab_genesis", &[])
            .unwrap()
            .get(0);
        assert_eq!(count, 1);
        tx.commit().unwrap();
    }
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_b}';"
        ))
        .unwrap();
        let count: i64 = tx
            .query_one("SELECT count(*) FROM collab_genesis", &[])
            .unwrap()
            .get(0);
        assert_eq!(count, 0, "forced RLS must isolate workspaces");
        tx.commit().unwrap();
    }

    // 5. Unset GUCs see 0 rows and reject INSERT.
    let dummy_sha_1 = [0x11u8; 32];
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(BEGIN_COLLAB_TRANSACTION_SQL).unwrap();
        let count: i64 = tx
            .query_one("SELECT count(*) FROM collab_genesis", &[])
            .unwrap()
            .get(0);
        assert_eq!(count, 0, "unset GUCs must return 0 rows");
        assert!(tx
            .execute(
                INSERT_COLLAB_SOURCE_SQL,
                &[
                    &tenant_a,
                    &ws_a,
                    &Uuid::from_u128(0x4999),
                    &"docx",
                    &dummy_sha_1.as_slice(),
                    &10i64,
                    &"t/a/w/a/b/unset",
                ],
            )
            .is_err());
        tx.rollback().unwrap();
    }

    // 6. WITH CHECK rejects cross-workspace INSERT (inserting ws_b row while bound to ws_a).
    let dummy_sha_2 = [0x22u8; 32];
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        assert!(tx
            .execute(
                INSERT_COLLAB_SOURCE_SQL,
                &[
                    &tenant_a,
                    &ws_b,
                    &Uuid::from_u128(0x4888),
                    &"docx",
                    &dummy_sha_2.as_slice(),
                    &10i64,
                    &"t/a/w/b/b/cross",
                ],
            )
            .is_err());
        tx.rollback().unwrap();
    }

    // 7. Immutability: BOTH UPDATE and DELETE are denied for `maktab_collab`.
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        assert!(tx
            .execute(
                "UPDATE collab_genesis SET codec = 'yrs_v1' WHERE doc_id = $1",
                &[&doc_a],
            )
            .is_err());
        tx.rollback().unwrap();
    }
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "{BEGIN_COLLAB_TRANSACTION_SQL} \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        assert!(tx
            .execute("DELETE FROM collab_genesis WHERE doc_id = $1", &[&doc_a])
            .is_err());
        tx.rollback().unwrap();
    }
}
