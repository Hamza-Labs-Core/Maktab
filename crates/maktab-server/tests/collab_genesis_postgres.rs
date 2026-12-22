//! S05-01 & S05-02 PostgreSQL 16 migration, RLS, published-upload genesis gate, and
//! production `PostgresGenesisStore` tests (`0501_collab_genesis.sql` + `0502_collab_log.sql`).
//!
//! Enforces:
//! - Runtime login created `NOINHERIT`, member of exactly one service role (`maktab_collab`)
//!   granted `WITH INHERIT FALSE, SET TRUE`.
//! - Every transaction activates `maktab_collab`, pins `search_path` to
//!   `'pg_catalog, public, pg_temp'`, and binds `maktab.tenant_id`, `maktab.workspace_id`,
//!   and `maktab.region` via parameterized `pg_catalog.set_config`.
//! - Genesis requires a Standard upload that passed quarantine (`state = 'published'`,
//!   `verdict = 'complete'`) and was published as a Drive version in the SAME workspace;
//!   quarantined, rejected, never-uploaded, and cross-workspace sources leave zero rows in
//!   `collab_sources`, `collab_manifests`, and `collab_genesis`.
//! - Forced RLS isolates tenants and workspaces; `UPDATE` and `DELETE` on immutable tables
//!   fail closed; tampered `manifest_json` fails closed on `load_genesis`.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (Linux CI) a missing `DATABASE_URL` fails; elsewhere skipped.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::EngineCapabilities;
use maktab_collab::preservation::inventory::{sha256_bytes, SandboxBudgets};
use maktab_collab::preservation::zip_sandbox::build_zip_archive;
use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::collab::{BlobId, Codec, CollabError, CorruptInputCode, Digest, NativeKind};
use maktab_protocol::{ActorId, DocumentId, HomeRegion, KeyId, TenantId, WorkspaceId};
use maktab_server::collab::{
    GenesisImportRequest, GenesisScope, GenesisService, GenesisStore, PostgresGenesisStore,
    PublishedUploadSource, RoomCipherKey, INSERT_COLLAB_SOURCE_SQL, SEALED_MANIFEST_MARKER_JSON,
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
       pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
       pg_catalog.set_config('maktab.region', $3::text, true)";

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
    let r = HomeRegion::MeKsa.as_str();
    tx.execute(BIND_GUCS_SQL, &[&t, &w, &r]).unwrap();
    tx
}

struct TestDb {
    admin_url: String,
    db_name: String,
    db_url: String,
    collab_url: String,
}

const PG_SETUP_ADVISORY_KEY: i64 = 5_568_621_401_980_123_456;

fn test_cipher_key(region: HomeRegion) -> RoomCipherKey {
    RoomCipherKey::new(region, KeyId(Uuid::from_u128(0xD501_0001)), [0xA1u8; 32])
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
            .execute("SELECT pg_advisory_lock($1)", &[&PG_SETUP_ADVISORY_KEY])
            .expect("acquire postgres setup advisory lock");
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
        let _ = admin.execute("SELECT pg_advisory_unlock($1)", &[&PG_SETUP_ADVISORY_KEY]);
        let collab_url = login_url(&base_url, &db_name);
        Some(Self {
            admin_url: base_url,
            db_name,
            db_url,
            collab_url,
        })
    }

    fn collab(&self) -> Client {
        Client::connect(&self.collab_url, NoTls).expect("connect as NOINHERIT collab login")
    }

    fn admin_db(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect admin to test db")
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

/// Seed an organization, workspace, root folder, Standard item, workspace key, upload,
/// quarantine record in the requested state (`published`, `quarantined`, or `rejected`),
/// and (when `published`) a committed Drive version pointing at `final_ref`.
#[allow(clippy::too_many_arguments)]
fn seed_drive_upload(
    admin: &mut Client,
    tenant: Uuid,
    workspace: Uuid,
    actor: Uuid,
    item_id: Uuid,
    upload_id: Uuid,
    final_ref: [u8; 32],
    state: &str,
    tag: u8,
) {
    let root_id = Uuid::from_u128(workspace.as_u128() ^ 0xF000_0001);
    let dek_id = Uuid::from_u128(workspace.as_u128() ^ 0xD000_0001);
    let op_id = Uuid::from_u128(upload_id.as_u128() ^ 0x0000_AAAA);
    let version_id = Uuid::from_u128(upload_id.as_u128() ^ 0x0000_BBBB);
    let obj_id = Uuid::from_u128(upload_id.as_u128() ^ 0x0000_CCCC);
    let req_id = Uuid::from_u128(upload_id.as_u128() ^ 0x0000_DDDD);
    let salt = [tag.wrapping_add(1); 32];
    let stage_ref = [tag.wrapping_add(2); 32];
    let sealed_digest = [tag.wrapping_add(3); 32];
    let storage_mac = [tag.wrapping_add(4); 32];
    let wrapped_dek = [0x99u8; 60];
    let req_mac = [tag.wrapping_add(5); 32];

    let mut tx = admin.transaction().expect("seed tx");
    let t = tenant.to_string();
    let w = workspace.to_string();
    tx.execute(
        "SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
                pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
                pg_catalog.set_config('maktab.region', 'me-ksa', true)",
        &[&t, &w],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO organizations (tenant_id) VALUES ($1) ON CONFLICT DO NOTHING",
        &[&tenant],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
         VALUES ($1, $2, 'me-ksa', 1073741824) ON CONFLICT DO NOTHING",
        &[&tenant, &workspace],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind, active) \
         VALUES ($1, $2, $3, 'member', true) ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &actor],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO drive_items \
            (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
         VALUES ($1, $2, $3, NULL, 'folder', 'Root', $4, 'standard') \
         ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &root_id, &actor],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
         VALUES ($1, $2, $3, $3, 0) ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &root_id],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO drive_items \
            (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
         VALUES ($1, $2, $3, $4, 'nosos', 'Doc.docx', $5, 'standard') \
         ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &item_id, &root_id, &actor],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
         VALUES ($1, $2, $3, $3, 0), ($1, $2, $4, $3, 1) ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &item_id, &root_id],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workspace_keys \
            (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version, wrapped_dek) \
         VALUES ($1, $2, $3, 1, 'kms://me-ksa/cranl-ksa/key-1', 1, $4) \
         ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &dek_id, &wrapped_dek.as_slice()],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO uploads \
            (tenant_id, workspace_id, op_id, actor_id, item_id, reserved, expires_at, request_mac, state) \
         VALUES ($1, $2, $3, $4, $5, 1024, now() + interval '1 hour', $6, 'open') \
         ON CONFLICT DO NOTHING",
        &[&tenant, &workspace, &op_id, &actor, &item_id, &req_mac.as_slice()],
    )
    .unwrap();

    // Advance quarantine_uploads legally through the state machine trigger.
    tx.execute(
        "INSERT INTO quarantine_uploads \
            (tenant_id, workspace_id, item_id, encryption_mode, version, upload_id, actor_id, \
             state, engine, declared_bytes, acl_epoch, request_id, op_id, expires_at) \
         VALUES ($1, $2, $3, 'standard', 1, $4, $5, 'reserved', 'nosos', 128, 1, $6, $7, \
                 now() + interval '1 hour')",
        &[
            &tenant, &workspace, &item_id, &upload_id, &actor, &req_id, &op_id,
        ],
    )
    .unwrap();
    tx.execute(
        "UPDATE quarantine_uploads SET state = 'receiving' \
          WHERE tenant_id = $1 AND upload_id = $2",
        &[&tenant, &upload_id],
    )
    .unwrap();
    tx.execute(
        "UPDATE quarantine_uploads \
            SET state = 'quarantined', actual_bytes = 128, dek_id = $3, \
                staging_salt = $4, staging_ref = $5, sealed_digest = $6 \
          WHERE tenant_id = $1 AND upload_id = $2",
        &[
            &tenant,
            &upload_id,
            &dek_id,
            &salt.as_slice(),
            &stage_ref.as_slice(),
            &sealed_digest.as_slice(),
        ],
    )
    .unwrap();

    if state == "rejected" {
        tx.execute(
            "UPDATE quarantine_uploads SET state = 'rejected', verdict = 'unsafe', reason = 'unsafe' \
              WHERE tenant_id = $1 AND upload_id = $2",
            &[&tenant, &upload_id],
        )
        .unwrap();
    } else if state == "published" {
        let job_id = Uuid::from_u128(upload_id.as_u128() ^ 0x0000_EEEE);
        tx.execute(
            "INSERT INTO parse_jobs \
                (tenant_id, workspace_id, upload_id, profile_ver, attempt, job_id, lease_until) \
             VALUES ($1, $2, $3, 1, 1, $4, now() + interval '60 seconds')",
            &[&tenant, &workspace, &upload_id, &job_id],
        )
        .unwrap();
        tx.execute(
            "UPDATE quarantine_uploads SET state = 'scanning', attempts = 1 \
              WHERE tenant_id = $1 AND upload_id = $2",
            &[&tenant, &upload_id],
        )
        .unwrap();
        tx.execute(
            "UPDATE parse_jobs SET verdict = 'complete' WHERE tenant_id = $1 AND job_id = $2",
            &[&tenant, &job_id],
        )
        .unwrap();
        tx.execute(
            "UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete' \
              WHERE tenant_id = $1 AND upload_id = $2",
            &[&tenant, &upload_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO write_reservations \
                (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, salt, \
                 chunk_count, total_len, encryption_mode) \
             VALUES ($1, $2, $3, $4, 1, 1, $5, $6, 1, 128, 'standard')",
            &[
                &tenant,
                &workspace,
                &item_id,
                &obj_id,
                &dek_id,
                &salt.as_slice(),
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO blobs \
                (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt, \
                 purpose, object_version, storage_mac, size_bytes, state, item_id, \
                 encryption_mode, purpose_code, schema_ver, sealed_digest) \
             VALUES ($1, $2, $3, $4, $5, 1, $6, 'original', 1, $7, 128, 'ready', $8, \
                     'standard', 1, 1, $9)",
            &[
                &tenant,
                &workspace,
                &final_ref.as_slice(),
                &obj_id,
                &dek_id,
                &salt.as_slice(),
                &storage_mac.as_slice(),
                &item_id,
                &sealed_digest.as_slice(),
            ],
        )
        .unwrap();
        tx.execute(
            "UPDATE quarantine_uploads SET state = 'published', final_ref = $3 \
              WHERE tenant_id = $1 AND upload_id = $2",
            &[&tenant, &upload_id, &final_ref.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO versions \
                (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id, \
                 frontier, kind, original, snapshot, manifest, projection) \
             VALUES ($1, $2, $3, $4, 1, $5, $6, '\\x00'::bytea, 'import', $7, $7, $7, $7)",
            &[
                &tenant,
                &workspace,
                &item_id,
                &version_id,
                &actor,
                &op_id,
                &final_ref.as_slice(),
            ],
        )
        .unwrap();
    }

    tx.commit().expect("commit seeded drive upload");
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
fn collab_genesis_enforces_noinherit_posture_rls_published_gate_and_atomic_txns() {
    let Some(db) = TestDb::create("rls") else {
        return;
    };
    let mut client = db.collab();

    // 0. Production PostgresGenesisStore verifies platform NOINHERIT single-service-role posture.
    let pg_store = PostgresGenesisStore::new(db.collab(), test_cipher_key(HomeRegion::MeKsa));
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
    let actor_a = Uuid::from_u128(0xAA01);
    let doc_a = Uuid::from_u128(0x3001);
    let doc_b = Uuid::from_u128(0x3002);
    let blob_a = Uuid::from_u128(0x4001);
    let blob_b = Uuid::from_u128(0x4002);
    let upload_pub = Uuid::from_u128(0x7001);
    let upload_pub_b = Uuid::from_u128(0x7005);
    let upload_quar = Uuid::from_u128(0x7002);
    let upload_rej = Uuid::from_u128(0x7003);
    let upload_ws_b = Uuid::from_u128(0x7004);
    let final_ref_a = [0xA1u8; 32];
    let final_ref_a2 = [0xA2u8; 32];
    let final_ref_b = [0xB2u8; 32];

    // Seed Drive uploads: published doc_a & doc_b in ws_a, quarantined, rejected, and published in ws_b.
    {
        let mut admin = db.admin_db();
        seed_drive_upload(
            &mut admin,
            tenant_a,
            ws_a,
            actor_a,
            doc_a,
            upload_pub,
            final_ref_a,
            "published",
            10,
        );
        seed_drive_upload(
            &mut admin,
            tenant_a,
            ws_a,
            actor_a,
            doc_b,
            upload_pub_b,
            final_ref_a2,
            "published",
            15,
        );
        seed_drive_upload(
            &mut admin,
            tenant_a,
            ws_a,
            actor_a,
            Uuid::from_u128(0x3102),
            upload_quar,
            [0xC2u8; 32],
            "quarantined",
            20,
        );
        seed_drive_upload(
            &mut admin,
            tenant_a,
            ws_a,
            actor_a,
            Uuid::from_u128(0x3103),
            upload_rej,
            [0xC3u8; 32],
            "rejected",
            30,
        );
        seed_drive_upload(
            &mut admin,
            tenant_a,
            ws_b,
            actor_a,
            Uuid::from_u128(0x3104),
            upload_ws_b,
            final_ref_b,
            "published",
            40,
        );
    }

    let pub_src_a = PublishedUploadSource {
        item_id: doc_a,
        version_seq: 1,
        upload_id: upload_pub,
        final_ref: Digest(final_ref_a),
        home_region: HomeRegion::MeKsa,
    };
    let pub_src_b = PublishedUploadSource {
        item_id: doc_b,
        version_seq: 1,
        upload_id: upload_pub_b,
        final_ref: Digest(final_ref_a2),
        home_region: HomeRegion::MeKsa,
    };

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

    let mut svc = GenesisService::new(
        pg_store,
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    );

    // 1b. S05-02 Genesis source gate: quarantined, rejected, never uploaded, and cross-workspace
    //     sources MUST ALL be refused with ZERO rows in collab_sources/manifests/genesis!
    let bad_sources = [
        PublishedUploadSource {
            item_id: Uuid::from_u128(0x3102),
            version_seq: 1,
            upload_id: upload_quar,
            final_ref: Digest([0xC2u8; 32]),
            home_region: HomeRegion::MeKsa,
        },
        PublishedUploadSource {
            item_id: Uuid::from_u128(0x3103),
            version_seq: 1,
            upload_id: upload_rej,
            final_ref: Digest([0xC3u8; 32]),
            home_region: HomeRegion::MeKsa,
        },
        PublishedUploadSource {
            item_id: Uuid::from_u128(0x3999),
            version_seq: 1,
            upload_id: Uuid::from_u128(0x7999),
            final_ref: Digest([0xC4u8; 32]),
            home_region: HomeRegion::MeKsa,
        },
        PublishedUploadSource {
            item_id: Uuid::from_u128(0x3104),
            version_seq: 1,
            upload_id: upload_ws_b,
            final_ref: Digest(final_ref_b),
            home_region: HomeRegion::MeKsa,
        },
    ];
    for (i, bad_src) in bad_sources.into_iter().enumerate() {
        let res = svc.import_source(GenesisImportRequest {
            scope: scope_a,
            actor_id: ActorId(actor_a),
            blob_id: BlobId(Uuid::from_u128(0x4500 + i as u128)),
            published_source: bad_src,
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: sha,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        });
        assert_eq!(res.err(), Some(CollabError::PermissionDenied));
    }

    // 2. Interrupted transaction leaves ZERO partial rows across all 3 tables.
    svc.store().set_fail_before_commit(true);
    let interrupted = svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_a),
        published_source: pub_src_a,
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
            assert_eq!(
                count, 0,
                "failed/interrupted genesis must leave 0 rows in {table}"
            );
        }
        tx.commit().unwrap();
    }

    // 3. Clean atomic publish through `GenesisService<PostgresGenesisStore>` writes all 3 tables
    //    and round-trips via `load_genesis`.
    let published = match svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_a),
        published_source: pub_src_a,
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
    assert_eq!(loaded.published_source, pub_src_a);
    assert_eq!(loaded.manifest_digest, published.manifest_digest);
    assert_eq!(loaded.projection_digest, published.projection_digest);
    assert_eq!(loaded.checkpoint, published.checkpoint);
    assert_eq!(loaded.manifest, published.manifest);
    assert_eq!(svc.store().load_genesis(scope_a, 99).unwrap(), None);

    // 3b. Attempting to bind doc_b to doc_a's source item MUST fail closed (doc_id == source_item_id).
    let cross_doc = svc.import_source(GenesisImportRequest {
        scope: scope_b,
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_a),
        published_source: pub_src_a,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(cross_doc.err(), Some(CollabError::PermissionDenied));

    // Importing doc_b from its OWN published source succeeds.
    svc.import_source(GenesisImportRequest {
        scope: scope_b,
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_b),
        published_source: pub_src_b,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    })
    .expect("genesis for second doc from its own published source must succeed");

    // 3c. Re-using `blob_a` with DIFFERENT bytes/digest MUST fail closed with DigestMismatch!
    let other_bytes = sample_docx("Tampered");
    let other_sha = sha256_bytes(&other_bytes);
    let conflict = svc.import_source(GenesisImportRequest {
        scope: scope_a,
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_a),
        published_source: pub_src_a,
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
        actor_id: ActorId(actor_a),
        blob_id: BlobId(blob_a),
        published_source: pub_src_a,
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
                    &doc_a,
                    &1i64,
                    &upload_pub,
                    &final_ref_a.as_slice(),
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
                    &doc_a,
                    &1i64,
                    &upload_pub,
                    &final_ref_a.as_slice(),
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

    // 8. Tampered sealed `encrypted_manifest` in Postgres MUST fail closed on `load_genesis` with `DigestMismatch`.
    {
        let mut admin = db.admin_db();
        admin
            .execute(
                "UPDATE collab_manifests \
                    SET encrypted_manifest = set_byte(encrypted_manifest, octet_length(encrypted_manifest) - 1, \
                        (get_byte(encrypted_manifest, octet_length(encrypted_manifest) - 1) # 255)) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                &[&tenant_a, &ws_a, &doc_a],
            )
            .expect("admin tamper encrypted_manifest");
    }
    assert_eq!(
        svc.store().load_genesis(scope_a, 1),
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
}

#[test]
fn postgres_genesis_enforces_doc_source_item_binding_and_drive_read_acl() {
    let Some(db) = TestDb::create("doc_acl") else {
        return;
    };
    let tenant = Uuid::from_u128(0x6101);
    let ws = Uuid::from_u128(0x6201);
    let owner = Uuid::from_u128(0x6A01);
    let reader = Uuid::from_u128(0x6A02);
    let outsider = Uuid::from_u128(0x6A03);
    let item_x = Uuid::from_u128(0x6301);
    let item_y = Uuid::from_u128(0x6302);
    let item_trashed = Uuid::from_u128(0x6303);
    let up_x = Uuid::from_u128(0x6701);
    let up_y = Uuid::from_u128(0x6702);
    let up_t = Uuid::from_u128(0x6703);
    let ref_x = [0x41u8; 32];
    let ref_y = [0x42u8; 32];
    let ref_t = [0x43u8; 32];

    {
        let mut admin = db.admin_db();
        seed_drive_upload(
            &mut admin,
            tenant,
            ws,
            owner,
            item_x,
            up_x,
            ref_x,
            "published",
            51,
        );
        seed_drive_upload(
            &mut admin,
            tenant,
            ws,
            owner,
            item_y,
            up_y,
            ref_y,
            "published",
            52,
        );
        seed_drive_upload(
            &mut admin,
            tenant,
            ws,
            owner,
            item_trashed,
            up_t,
            ref_t,
            "published",
            53,
        );
        // Make item_x restricted so only owner or explicit ACL readers may open it.
        admin
            .execute(
                "UPDATE drive_items SET boundary = 'restricted' \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&tenant, &ws, &item_x],
            )
            .unwrap();
        // Add `reader` and `outsider` as active workspace members; grant ACL read ONLY to `reader`.
        admin
            .execute(
                "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind, active) \
                 VALUES ($1, $2, $3, 'member', true), ($1, $2, $4, 'member', true)",
                &[&tenant, &ws, &reader, &outsider],
            )
            .unwrap();
        admin
            .execute(
                "INSERT INTO acl_entries \
                    (tenant_id, workspace_id, item_id, subject_kind, subject_id, role) \
                 VALUES ($1, $2, $3, 'user', $4, 1)",
                &[&tenant, &ws, &item_x, &reader],
            )
            .unwrap();
        // Trash `item_trashed` (respecting Drive's 720h purge_after check constraint).
        admin
            .execute(
                "UPDATE drive_items \
                    SET trashed_at = v.ts, purge_after = v.ts + interval '720 hours' \
                   FROM (SELECT now() AS ts) v \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                &[&tenant, &ws, &item_trashed],
            )
            .unwrap();
    }

    let bytes = sample_docx("ACL check");
    let sha = sha256_bytes(&bytes);
    let pg_store = PostgresGenesisStore::new(db.collab(), test_cipher_key(HomeRegion::MeKsa));
    let mut svc = GenesisService::new(
        pg_store,
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    );

    let src_x = PublishedUploadSource {
        item_id: item_x,
        version_seq: 1,
        upload_id: up_x,
        final_ref: Digest(ref_x),
        home_region: HomeRegion::MeKsa,
    };
    let src_t = PublishedUploadSource {
        item_id: item_trashed,
        version_seq: 1,
        upload_id: up_t,
        final_ref: Digest(ref_t),
        home_region: HomeRegion::MeKsa,
    };
    let scope_x = GenesisScope {
        tenant_id: TenantId(tenant),
        workspace_id: WorkspaceId(ws),
        doc_id: DocumentId(item_x),
    };
    let scope_t = GenesisScope {
        tenant_id: TenantId(tenant),
        workspace_id: WorkspaceId(ws),
        doc_id: DocumentId(item_trashed),
    };

    // 1. Outsider without Drive ACL read on restricted item_x is refused by the DB gate!
    let res_outsider = svc.import_source(GenesisImportRequest {
        scope: scope_x,
        actor_id: ActorId(outsider),
        blob_id: BlobId(Uuid::from_u128(0x6401)),
        published_source: src_x,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(res_outsider.err(), Some(CollabError::PermissionDenied));

    // 2. Trashed source item is refused by the DB gate even for its owner!
    let res_trashed = svc.import_source(GenesisImportRequest {
        scope: scope_t,
        actor_id: ActorId(owner),
        blob_id: BlobId(Uuid::from_u128(0x6402)),
        published_source: src_t,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    });
    assert_eq!(res_trashed.err(), Some(CollabError::PermissionDenied));

    // 3. Explicit ACL reader succeeds for matching doc_id == source_item_id.
    let blob_x = Uuid::from_u128(0x6403);
    svc.import_source(GenesisImportRequest {
        scope: scope_x,
        actor_id: ActorId(reader),
        blob_id: BlobId(blob_x),
        published_source: src_x,
        kind: NativeKind::Docx,
        codec: Codec::LoroV1,
        expected_sha256: sha,
        expected_bytes: bytes.len() as u64,
        source_bytes: &bytes,
        budgets: SandboxBudgets::default(),
    })
    .expect("ACL reader must be allowed to initialize genesis");

    // 4. Direct SQL attempt to insert `collab_manifests` for `doc_id = item_y` referencing
    //    `source_blob_id = blob_x` (whose `source_item_id` is `item_x`) MUST fail the composite FK!
    let mut raw_client = db.collab();
    let mut tx = bind_scope_tx(&mut raw_client, tenant, ws);
    let dig = [0x77u8; 32];
    let dummy_dek = Uuid::from_u128(0xD501_0001);
    let mut dummy_sealed = b"\x87dMKS1".to_vec();
    dummy_sealed.extend_from_slice(&[0x55u8; 64]);
    let fk_err = tx.execute(
        "INSERT INTO collab_manifests \
            (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, manifest_ver, \
             baseline_digest, manifest_json, dek_id, encrypted_manifest) \
         VALUES ($1, $2, $3, $4, $5, 1, $4, ($6::text)::jsonb, $7, $8)",
        &[
            &tenant,
            &ws,
            &item_y,
            &dig.as_slice(),
            &blob_x,
            &SEALED_MANIFEST_MARKER_JSON,
            &dummy_dek,
            &dummy_sealed.as_slice(),
        ],
    );
    assert!(
        fk_err.is_err(),
        "collab_manifests_source_doc_fk must reject doc_id != source_item_id"
    );
    tx.rollback().unwrap();
}

#[test]
fn postgres_genesis_seals_snapshot_and_manifest_rejects_plaintext_tamper_and_supports_dek_rotation()
{
    let Some(db) = TestDb::create("sealed_genesis") else {
        return;
    };
    let tenant = Uuid::from_u128(0x7101);
    let ws = Uuid::from_u128(0x7201);
    let owner = Uuid::from_u128(0x7A01);
    let doc_id = Uuid::from_u128(0x7301);
    let upload_id = Uuid::from_u128(0x7701);
    let blob_id = Uuid::from_u128(0x7401);
    let final_ref = [0x91u8; 32];

    {
        let mut admin = db.admin_db();
        seed_drive_upload(
            &mut admin,
            tenant,
            ws,
            owner,
            doc_id,
            upload_id,
            final_ref,
            "published",
            71,
        );
    }

    let body_canary = "CANARY_PG_GENESIS_تَقْرِير_SECRET_77";
    let part_canary = "CANARY_PG_SHEET_NAME_77";
    let doc_xml =
        format!("<w:document><w:body><w:p><w:t>{body_canary}</w:t></w:p></w:body></w:document>");
    let part_path = format!("word/customXml/{part_canary}.xml");
    let bytes = build_zip_archive(&[
        (
            "[Content_Types].xml",
            br#"<Types><Default Extension="xml" ContentType="application/xml"/></Types>"#
                .as_slice(),
        ),
        ("word/document.xml", doc_xml.as_bytes()),
        (part_path.as_str(), b"<custom/>"),
    ])
    .unwrap();
    let sha = sha256_bytes(&bytes);

    let k1 = RoomCipherKey::new(
        HomeRegion::MeKsa,
        KeyId(Uuid::from_u128(0xD701)),
        [0x33; 32],
    );
    let k2 = k1.rotate(KeyId(Uuid::from_u128(0xD702)), [0x44; 32]);
    let wrong_key = RoomCipherKey::new(
        HomeRegion::MeKsa,
        KeyId(Uuid::from_u128(0xD701)),
        [0x88; 32],
    );

    let pg_store = PostgresGenesisStore::new(db.collab(), k1.clone());
    let mut svc = GenesisService::new(
        pg_store,
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    );
    let sc = GenesisScope {
        tenant_id: TenantId(tenant),
        workspace_id: WorkspaceId(ws),
        doc_id: DocumentId(doc_id),
    };
    let published = svc
        .import_source(GenesisImportRequest {
            scope: sc,
            actor_id: ActorId(owner),
            blob_id: BlobId(blob_id),
            published_source: PublishedUploadSource {
                item_id: doc_id,
                version_seq: 1,
                upload_id,
                final_ref: Digest(final_ref),
                home_region: HomeRegion::MeKsa,
            },
            kind: NativeKind::Docx,
            codec: Codec::LoroV1,
            expected_sha256: sha,
            expected_bytes: bytes.len() as u64,
            source_bytes: &bytes,
            budgets: SandboxBudgets::default(),
        })
        .expect("sealed postgres genesis publish");

    // 1. Raw PostgreSQL columns MUST NOT contain either canary and MUST store dek_id + MKS1.
    {
        let mut admin = db.admin_db();
        let g_row = admin
            .query_one(
                "SELECT dek_id, checkpoint_bytes FROM collab_genesis \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND epoch = 1",
                &[&tenant, &ws, &doc_id],
            )
            .unwrap();
        let g_dek: Option<Uuid> = g_row.get(0);
        let g_bytes: Vec<u8> = g_row.get(1);
        assert_eq!(g_dek, Some(k1.dek_id.0));
        assert!(g_bytes.starts_with(b"\x87dMKS1"));
        assert!(
            !g_bytes
                .windows(body_canary.len())
                .any(|w| w == body_canary.as_bytes()),
            "collab_genesis.checkpoint_bytes leaked plaintext document body"
        );

        let m_row = admin
            .query_one(
                "SELECT dek_id, manifest_json::text, encrypted_manifest FROM collab_manifests \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3",
                &[&tenant, &ws, &doc_id],
            )
            .unwrap();
        let m_dek: Option<Uuid> = m_row.get(0);
        let m_json_text: String = m_row.get(1);
        let m_enc: Vec<u8> = m_row.get(2);
        assert_eq!(m_dek, Some(k1.dek_id.0));
        assert!(m_enc.starts_with(b"\x87dMKS1"));
        assert!(!m_json_text.contains(part_canary));
        assert!(!m_json_text.contains(body_canary));
        assert!(
            !m_enc
                .windows(part_canary.len())
                .any(|w| w == part_canary.as_bytes()),
            "collab_manifests.encrypted_manifest leaked custom part path"
        );

        // Unsealed plaintext INSERT into collab_genesis is rejected by DB trigger with MK409.
        let mut raw_c = db.collab();
        let mut tx = bind_scope_tx(&mut raw_c, tenant, ws);
        let err = tx
            .execute(
                "INSERT INTO collab_genesis \
                    (tenant_id, workspace_id, doc_id, epoch, codec, schema_ver, \
                     manifest_digest, projection_digest, checkpoint_bytes, stamp_vector, stamp_frontier) \
                 VALUES ($1, $2, $3, 2, 'loro_v1', 1, $4, $5, $6, '\\x00'::bytea, '\\x00'::bytea)",
                &[
                    &tenant,
                    &ws,
                    &doc_id,
                    &published.manifest_digest.0.as_slice(),
                    &published.projection_digest.0.as_slice(),
                    &b"PLAINTEXT_SHOULD_FAIL".as_slice(),
                ],
            )
            .unwrap_err();
        assert_eq!(err.as_db_error().map(|d| d.code().code()), Some("MK409"));
        tx.rollback().unwrap();
    }

    // 2. Read succeeds after workspace DEK rotation (k2 retains k1).
    svc.store().rotate_cipher_key(k2.clone());
    let loaded = svc.store().load_genesis(sc, 1).unwrap().unwrap();
    assert_eq!(loaded.checkpoint.snapshot, published.checkpoint.snapshot);
    assert_eq!(loaded.manifest, published.manifest);

    // 3. Wrong key fails closed.
    svc.store().rotate_cipher_key(wrong_key);
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
    svc.store().rotate_cipher_key(k2);

    // 4. Tampering `collab_genesis.checkpoint_bytes` fails closed.
    {
        let mut admin = db.admin_db();
        admin
            .execute(
                "UPDATE collab_genesis \
                    SET checkpoint_bytes = set_byte(checkpoint_bytes, octet_length(checkpoint_bytes) - 1, \
                        (get_byte(checkpoint_bytes, octet_length(checkpoint_bytes) - 1) # 255)) \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND epoch = 1",
                &[&tenant, &ws, &doc_id],
            )
            .unwrap();
    }
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );

    // 5. Legacy pre-existing unsealed row (dek_id IS NULL) fails closed, never silently read.
    {
        let mut admin = db.admin_db();
        admin
            .execute(
                "UPDATE collab_genesis SET dek_id = NULL, checkpoint_bytes = $4 \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND doc_id = $3 AND epoch = 1",
                &[
                    &tenant,
                    &ws,
                    &doc_id,
                    &published.checkpoint.snapshot.as_slice(),
                ],
            )
            .unwrap();
    }
    assert_eq!(
        svc.store().load_genesis(sc, 1).err(),
        Some(CollabError::CorruptInput {
            code: CorruptInputCode::DigestMismatch
        })
    );
}
