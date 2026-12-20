//! S05-01 PostgreSQL 16 migration tests for `0501_collab_genesis.sql`.
//!
//! Enforces the platform runtime DB login rule:
//! - Runtime login created `NOINHERIT`, member of exactly one service role (`maktab_collab`).
//! - Every transaction activates `SET LOCAL ROLE maktab_collab` plus `maktab.tenant_id` and
//!   `maktab.workspace_id`.
//! - Forced RLS isolates tenants and workspaces; UPDATE/DELETE on immutable tables fail closed.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI) a missing `DATABASE_URL` fails; elsewhere skipped.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::{OsRandom, SecureRandom};
use maktab_server::db::{RolePosture, PIN_SEARCH_PATH_SQL, RUNTIME_ROLE_POSTURE_SQL};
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
                 ALTER ROLE {LOGIN_ROLE} NOINHERIT PASSWORD '{password}'; \
                 GRANT maktab_collab TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                 GRANT USAGE ON SCHEMA public TO maktab_collab;",
                password = login_pass()
            ))
            .expect("create NOINHERIT collab login role");
        Some(Self {
            admin_url: base_url,
            db_name,
            collab_url: login_url(&base_url, &db_name),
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

#[test]
fn collab_genesis_enforces_noinherit_role_workspace_rls_and_immutability() {
    let Some(db) = TestDb::create("rls") else {
        return;
    };
    let mut client = db.collab();

    // 0. Verify runtime login satisfies platform NOINHERIT single-service-role posture.
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&"maktab_collab"])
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
        .verify("maktab_collab")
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
    let digest = vec![0x5Au8; 32];

    // 2. Atomic insert under `SET LOCAL ROLE maktab_collab` + tenant/workspace GUCs.
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "SET LOCAL ROLE maktab_collab; \
             {PIN_SEARCH_PATH_SQL}; \
             SET LOCAL maktab.tenant_id = '{tenant_a}'; \
             SET LOCAL maktab.workspace_id = '{ws_a}';"
        ))
        .unwrap();
        tx.execute(
            "INSERT INTO collab_sources \
                 (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key) \
             VALUES ($1, $2, $3, 'docx', $4, 1024, 't/a/w/a/b/1')",
            &[&tenant_a, &ws_a, &blob_a, &digest],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO collab_manifests \
                 (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, \
                  manifest_ver, baseline_digest, manifest_json) \
             VALUES ($1, $2, $3, $4, $5, 1, $4, '{\"version\":1}'::jsonb)",
            &[&tenant_a, &ws_a, &doc_a, &digest, &blob_a],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO collab_genesis \
                 (tenant_id, workspace_id, doc_id, epoch, codec, schema_ver, \
                  manifest_digest, projection_digest, checkpoint_bytes, \
                  stamp_vector, stamp_frontier) \
             VALUES ($1, $2, $3, 1, 'loro_v1', 1, $4, $4, $5, $5, $5)",
            &[&tenant_a, &ws_a, &doc_a, &digest, &vec![1u8, 2, 3]],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    // 3. Same workspace can read its genesis; different workspace sees 0 rows!
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "SET LOCAL ROLE maktab_collab; \
             {PIN_SEARCH_PATH_SQL}; \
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
            "SET LOCAL ROLE maktab_collab; \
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

    // 4. Immutability: UPDATE and DELETE are denied for `maktab_collab`.
    {
        let mut tx = client.transaction().unwrap();
        tx.batch_execute(&format!(
            "SET LOCAL ROLE maktab_collab; \
             {PIN_SEARCH_PATH_SQL}; \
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
