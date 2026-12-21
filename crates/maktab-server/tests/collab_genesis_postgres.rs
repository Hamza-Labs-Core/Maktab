//! S05-01 PostgreSQL 16 migration, RLS, and production `PostgresGenesisStore` tests for
//! `0501_collab_genesis.sql`.
//!
//! Enforces the platform runtime DB login rule:
//! - Runtime login created `NOINHERIT`, member of exactly one service role (`maktab_collab`)
//!   granted `WITH INHERIT FALSE, SET TRUE`.
//! - Every transaction activates `maktab_collab`, pins `search_path` to
//!   `'pg_catalog, public, pg_temp'`, and binds `maktab.tenant_id` and `maktab.workspace_id`
//!   via parameterized `pg_catalog.set_config`.
//! - Forced RLS isolates tenants and workspaces (`SELECT`, `WITH CHECK` `INSERT`, unset GUC);
//!   `UPDATE` and `DELETE` on immutable tables fail closed.
//! - Production `PostgresGenesisStore` writes all 3 tables in one transaction; an interrupted
//!   write leaves zero partial rows; identical `blob_id` reuse succeeds while conflicting
//!   `blob_id` digests and duplicate `(doc_id, epoch)` fail closed; `load_genesis` round-trips.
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
    GenesisImportRequest, GenesisScope, GenesisService, GenesisStore, PostgresGenesisStore,
    INSERT_COLLAB_SOURCE_SQL,
};
use maktab_server::db::{
    BEGIN_COLLAB_TRANSACTION_SQL, COLLAB_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, SET_COLLAB_ROLE_SQL,
};
use maktab_server::MIGRATIONS;
use postgres::{Client, NoTls, Transaction};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

const LOGIN_ROLE: &str = "maktab_test_collab_login";

const BIND_GUCS_SQL: &str = "\
SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
       pg_catalog.set_config('maktab.workspace_id', $2::text, true)";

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

fn bind_scope_tx<'a>(client: &'a mut Client, tenant: Uuid, workspace: Uuid) -> Transaction<'a> {
    let mut tx = client.transaction().unwrap();
    tx.execute(SET_COLLAB_ROLE_SQL, &[]).unwrap();
    tx.execute(PIN_SEARCH_PATH_SQL, &[]).unwrap();
    let t = tenant.to_string();
    let w = workspace.to_string();
    tx.execute(BIND_GUCS_SQL, &[&t, &w]).unwrap();
    tx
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

fn sample_docx(body: &str) -> Vec<u8> {
    let doc_xml = format!("<w:document><w:body><w:p><w:t>{body}</w:t></w:p></w:body></w:document>");
    build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        ("word/document.xml", doc_xml.as_bytes()),
    ])
    .unwrap()
}

#[test]
fn collab_genesis_enforces_noinherit_posture_rls_immutability_and_atomic_txns() {
    let Some(db) = TestDb::create("rls") else {
        return;
    };
    let mut client = db.collab();

    // 0. Production PostgresGenesisStore verifies platform NOINHERIT single-service-role posture.
    let pg_store = PostgresGenesisStore::new(db.collab());
    pg_store
        .verify_role_posture()
        .expect("collab login role posture");

    // 1. Without `SET LOCAL ROLE maktab_collab`, NOINHERIT login cannot query collab tables.
    assert!(client
        .query("SELECT count(*) FROM collab_sources", &[])
        .is_err());

    let tenant_a = Uuid::from_u128(0x1001);
    let ws_a = Uuid::from_u128(0x2001);
    let ws_b = Uuid::from_u128(0x2002);
    let doc_a = Uuid::from_u128(0x3001);
    let doc_b = Uuid::from_u128(0x3002);
    let doc_c = Uuid::from_u128(0x3003);
    let blob_a = Uuid::from_u128(0x4001);
    let bytes = sample_docx("Hello");
    let sha = sha256_bytes(&bytes);
    let scope_a = GenesisScope {
        tenant_id: TenantId(tenant_a),
        workspace_id: WorkspaceId(ws_a),
        doc_id: DocumentId(doc_a),
    };
    let scope_b = GenesisScope {
        tenant_id: TenantId(tenant_a),
        workspace_id: WorkspaceId(ws_a),
        doc_id: DocumentId(doc_b),
    };
    let scope_c = GenesisScope {
        tenant_id: TenantId(tenant_a),
        workspace_id: WorkspaceId(ws_a),
        doc_id: DocumentId(doc_c),
    };

    // 2. Interrupted transaction leaves ZERO partial rows across all 3 tables.
    let mut svc = GenesisService::new(
        pg_store,
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    );
    svc.store().set_fail_before_commit(true);
    let interrupted = svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(interrupted.err(), Some(CollabError::StorageFailed));

    {
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_a);
        let search_path: String = tx
            .query_one("SELECT current_setting('search_path')", &[])
            .unwrap()
            .get(0);
        assert_eq!(search_path, "pg_catalog, public, pg_temp");
        for table in ["collab_sources", "collab_manifests", "collab_genesis"] {
            let count: i64 = tx
                .query_one(&format!("SELECT count(*) FROM {table}"), &[])
                .unwrap()
                .get(0);
            assert_eq!(count, 0, "interrupted genesis must leave 0 rows in {table}");
        }
        tx.commit().unwrap();
    }

    // 3. Clean atomic publish through `GenesisService<PostgresGenesisStore>` writes all 3 tables
    //    and round-trips via `load_genesis`.
    let published = match svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    }) {
        Ok(pub_gen) => pub_gen,
        Err(err) => panic!(
            "atomic postgres genesis publish failed: {err:?} (pg_diag={:?})",
            svc.store().last_pg_diag()
        ),
    };

    let loaded = svc
        .store()
        .load_genesis(scope_a, 1)
        .expect("load_genesis query")
        .expect("genesis row must exist");
    assert_eq!(loaded.scope, scope_a);
    assert_eq!(loaded.manifest_digest, published.manifest_digest);
    assert_eq!(loaded.projection_digest, published.projection_digest);
    assert_eq!(loaded.checkpoint, published.checkpoint);
    assert_eq!(loaded.manifest, published.manifest);
    assert_eq!(svc.store().load_genesis(scope_a, 99).unwrap(), None);

    // 3b. Re-importing the exact same `blob_id` with identical bytes for a second document succeeds.
    svc.import_source(GenesisImportRequest {
        scope: scope_b,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    })
    .expect("idempotent source blob reuse for second doc must succeed");

    // 3c. Re-using `blob_id` with DIFFERENT bytes/digest MUST fail closed with DigestMismatch!
    let other_bytes = sample_docx("Tampered");
    let other_sha = sha256_bytes(&other_bytes);
    let conflict = svc.import_source(GenesisImportRequest {
        scope: scope_c,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: other_sha,
        expected_bytes: other_bytes.len() as u64,
        source_bytes: &other_bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(
        conflict.err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );

    // 3d. Duplicate `(doc_id, epoch)` MUST map to `StaleEpoch`.
    let dup_epoch = svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(Uuid::from_u128(0xAA01)),
        blob_id: BlobId(blob_a),
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(
        dup_epoch.err(),
        Some(CollabError::StaleEpoch {
            expected: 2,
            actual: 1
        })
    );

    // 4. Same workspace reads 2 rows (`doc_a` + `doc_b`); cross-workspace reads 0 rows.
    {
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_a);
        let count: i64 = tx
            .query_one("SELECT count(*) FROM collab_genesis", &[])
            .unwrap()
            .get(0);
        assert_eq!(count, 2);
        tx.commit().unwrap();
    }
    {
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_b);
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
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_a);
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
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_a);
        assert!(tx
            .execute(
                "UPDATE collab_genesis SET codec = 'yrs_v1' WHERE doc_id = $1",
                &[&doc_a],
            )
            .is_err());
        tx.rollback().unwrap();
    }
    {
        let mut tx = bind_scope_tx(&mut client, tenant_a, ws_a);
        assert!(tx
            .execute("DELETE FROM collab_genesis WHERE doc_id = $1", &[&doc_a])
            .is_err());
        tx.rollback().unwrap();
    }

    // 8. Tampered `manifest_json` in Postgres (simulating storage corruption via superuser)
    //    MUST fail closed on `load_genesis` with `DigestMismatch` after recomputing the digest.
    {
        let mut admin = Client::connect(
            &with_db_name(&base_database_url().unwrap(), &db.db_name),
            NoTls,
        )
        .expect("connect admin to test db");
        admin
            .execute(
                "UPDATE collab_manifests \
                    SET manifest_json = jsonb_set(manifest_json, '{fonts}', '\"tampered-fonts\"'::jsonb) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                &[&tenant_a, &ws_a, &doc_a],
            )
            .expect("admin tamper manifest_json");
    }
    assert_eq!(
        svc.store().load_genesis(scope_a, 1),
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
}
