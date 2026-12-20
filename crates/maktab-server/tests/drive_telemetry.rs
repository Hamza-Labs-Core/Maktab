//! Dedicated integration binary for Drive telemetry secret-canary verification (S06-01).
//!
//! Runs in its own process so `tracing-core` callsite interest registration cannot race
//! with unsubscribed tests, writes to a rotating JSON file sink, injects canaries into
//! filenames/content/errors, and verifies only allowlisted fields reach disk.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::blob::{
    DekContext, InMemoryKmsBroker, KmsKeyBroker, WorkspaceBlobKeys, DEK_LEN,
};
use maktab_crypto::{OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::{
    BlobPurpose, DekId, DriveScope, ItemId, ItemKind, Revision, VersionId, VersionKind,
};
use maktab_protocol::{ActorId, HomeRegion, OperationId, TenantId, WorkspaceId};
use maktab_server::clock::ManualClock;
use maktab_server::drive::blobs::{
    BlobStore, ByteStream, DriveBlobService, UploadLease, VersionParts,
};
use maktab_server::drive::pg::{apply_all_migrations, verify_runtime_login_role, PgDriveTx};
use maktab_server::drive::quota::{DriveQuotaService, ReserveUpload};
use maktab_server::drive::trash::DriveTrashService;
use maktab_server::drive::tree::{
    BootstrapWorkspace, CreateItem, DriveTree, DriveTreeService, MoveItem, Trash,
};
use maktab_server::drive::{
    DriveDbRole, InMemoryObjectStorage, InMemoryRetentionHolds, TestAuthorizer,
};
use maktab_telemetry::TelemetryConfig;
use postgres::{Client, NoTls};
use serde_json::Value;
use std::fs;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const TEST_APP_LOGIN: &str = "maktab_test_telem_app_login";
const TEST_PURGE_LOGIN: &str = "maktab_test_telem_purge_login";
const TEST_ADMIN_LOGIN: &str = "maktab_test_telem_admin_login";

/// Test-only: every new workspace gets an active key generation with the `dek_id` of the
/// test blob service (`Uuid::from_u128(99)`), so Standard blobs satisfy `blobs_key_fk`.
/// The key reference is a name only and the wrapped bytes are synthetic.
const TEST_WORKSPACE_KEY_SQL: &str = r#"
CREATE FUNCTION test_register_workspace_key() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $f$
BEGIN
    INSERT INTO public.workspace_keys
        (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version, wrapped_dek)
    VALUES (
        NEW.tenant_id,
        NEW.workspace_id,
        '00000000-0000-0000-0000-000000000063'::uuid,
        1,
        CASE NEW.home_region
            WHEN 'me-ksa' THEN 'kms://me-ksa/cranl-ksa/test-workspace-key'
            WHEN 'eu' THEN 'kms://eu/cranl-eu/test-workspace-key'
            ELSE 'kms://us/cranl-us/test-workspace-key'
        END,
        1,
        decode(repeat('ab', 60), 'hex'));
    RETURN NULL;
END
$f$;
CREATE TRIGGER test_register_workspace_key AFTER INSERT ON workspaces
    FOR EACH ROW EXECUTE FUNCTION test_register_workspace_key();
"#;

fn test_role_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random test role password");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn now_unix() -> UnixTime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_secs();
    UnixTime(secs)
}

fn role_url(base_url: &str, role: &str, password: &str, db_name: &str) -> String {
    let after_scheme = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("DATABASE_URL must start with postgres://");
    let (_, host_and_db) = after_scheme
        .split_once('@')
        .expect("DATABASE_URL must include credentials");
    let (host_port, _) = host_and_db
        .rsplit_once('/')
        .expect("DATABASE_URL must include /dbname");
    format!("postgres://{role}:{password}@{host_port}/{db_name}")
}

#[test]
fn drive_telemetry_emits_allowlisted_fields_and_redacts_all_canaries() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("drive");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();

    let canary_filename = "CANARY_SECRET_CONTRACT_عقد_9991.docx";
    let canary_content = b"CANARY_PLAINTEXT_BODY_DO_NOT_LOG_8882";
    let canary_url = "https://canary-bucket.internal/secret-key-7773";

    if let Some(base_url) = std::env::var("DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
    {
        let db_name = "maktab_s06_01_telemetry";
        let pass = test_role_pass();
        let mut admin = Client::connect(&base_url, NoTls).unwrap();
        admin
            .batch_execute(&format!(
                "DO $$ BEGIN \
                    BEGIN CREATE ROLE maktab_drive_app NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE maktab_drive_purge NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE maktab_drive_admin NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_APP_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_PURGE_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                    BEGIN CREATE ROLE {TEST_ADMIN_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {TEST_APP_LOGIN} NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                 ALTER ROLE {TEST_PURGE_LOGIN} NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                 ALTER ROLE {TEST_ADMIN_LOGIN} NOINHERIT PASSWORD '{pass}' NOSUPERUSER NOBYPASSRLS; \
                 GRANT maktab_drive_app TO {TEST_APP_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT maktab_drive_purge TO {TEST_PURGE_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT maktab_drive_admin TO {TEST_ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE;"
            ))
            .unwrap();
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .unwrap();
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .unwrap();
        let (prefix, _) = base_url.rsplit_once('/').unwrap();
        let db_url = format!("{prefix}/{db_name}");
        let mut migrator = Client::connect(&db_url, NoTls).unwrap();
        apply_all_migrations(&mut migrator).unwrap();
        migrator.batch_execute(TEST_WORKSPACE_KEY_SQL).unwrap();
        migrator
            .batch_execute(&format!(
                "GRANT CONNECT ON DATABASE {db_name} TO {TEST_APP_LOGIN}, {TEST_PURGE_LOGIN}, {TEST_ADMIN_LOGIN};"
            ))
            .unwrap();
        drop(migrator);

        let mut app_client =
            Client::connect(&role_url(&base_url, TEST_APP_LOGIN, pass, db_name), NoTls).unwrap();
        let mut purge_client =
            Client::connect(&role_url(&base_url, TEST_PURGE_LOGIN, pass, db_name), NoTls).unwrap();
        let mut admin_client =
            Client::connect(&role_url(&base_url, TEST_ADMIN_LOGIN, pass, db_name), NoTls).unwrap();
        let app_verified = verify_runtime_login_role(&mut app_client, DriveDbRole::App).unwrap();
        let purge_verified =
            verify_runtime_login_role(&mut purge_client, DriveDbRole::Purge).unwrap();
        let admin_verified =
            verify_runtime_login_role(&mut admin_client, DriveDbRole::Admin).unwrap();

        let sc = DriveScope {
            tenant_id: TenantId(Uuid::from_u128(101)),
            workspace_id: WorkspaceId(Uuid::from_u128(202)),
            region: HomeRegion::MeKsa,
        };
        let owner = ActorId(Uuid::from_u128(303));
        let root_id = ItemId(Uuid::from_u128(1));
        let folder_a = ItemId(Uuid::from_u128(2));
        let folder_b = ItemId(Uuid::from_u128(3));
        let doc_id = ItemId(Uuid::from_u128(4));

        let auth = Arc::new(TestAuthorizer::new());
        let holds = Arc::new(InMemoryRetentionHolds::new());
        let storage = Arc::new(InMemoryObjectStorage::new());
        let clock = Arc::new(ManualClock::new(now_unix()));
        let root_secret = SecretBytes::random(&OsRandom, 32).unwrap();
        let keys = WorkspaceBlobKeys::derive_from_regional_root(
            sc.region,
            sc.tenant_id,
            sc.workspace_id,
            &root_secret,
        )
        .unwrap();
        let kms = Arc::new(
            InMemoryKmsBroker::new(
                sc.region,
                SecretBytes::from_slice(&[0x11; DEK_LEN]),
                Box::new(OsRandom),
            )
            .unwrap(),
        );
        let dek_id = DekId(Uuid::from_u128(99));
        let dek = SecretBytes::random(&OsRandom, DEK_LEN).unwrap();
        let wrapped = kms
            .wrap_dek(
                &DekContext {
                    region: sc.region,
                    tenant_id: sc.tenant_id,
                    workspace_id: sc.workspace_id,
                    dek_id,
                    key_version: 1,
                },
                &dek,
            )
            .unwrap();

        let tree = DriveTreeService::new(
            auth.clone(),
            clock.clone(),
            Arc::new(OsRandom),
            keys.clone(),
        );
        let quota =
            DriveQuotaService::new(auth.clone(), clock.clone(), keys.clone(), 64 * 1024 * 1024);
        let blobs = DriveBlobService::new(
            auth.clone(),
            holds.clone(),
            kms,
            storage,
            clock.clone(),
            Arc::new(OsRandom),
            keys.clone(),
            wrapped,
            64 * 1024 * 1024,
        );
        let trash = DriveTrashService::new(auth, holds, clock.clone(), Arc::new(OsRandom), keys);

        let mut atx = PgDriveTx::begin(&mut admin_client, &admin_verified, sc, false).unwrap();
        tree.bootstrap_workspace(
            &mut atx.scoped(),
            BootstrapWorkspace {
                root_id,
                owner_id: owner,
                root_name: String::from(canary_filename),
                quota_bytes: 100_000,
                vault: false,
            },
        )
        .unwrap();
        atx.commit().unwrap();

        let mut tx = PgDriveTx::begin(&mut app_client, &app_verified, sc, true).unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(10)),
                item_id: folder_a,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from(canary_filename),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(11)),
                item_id: folder_b,
                parent_id: root_id,
                kind: ItemKind::Folder,
                name: String::from(canary_url),
                vault: false,
            },
        )
        .unwrap();
        tree.create_item(
            &mut tx.scoped(),
            CreateItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(12)),
                item_id: doc_id,
                parent_id: folder_a,
                kind: ItemKind::Nosos,
                name: String::from(canary_filename),
                vault: false,
            },
        )
        .unwrap();
        // 1. tree.move
        tree.move_item(
            &mut tx.scoped(),
            MoveItem {
                actor_id: owner,
                op_id: OperationId(Uuid::from_u128(13)),
                item_id: doc_id,
                destination_id: folder_b,
                expected_revision: Revision(1),
            },
        )
        .unwrap();
        // 2. quota.reserve
        let up_op = OperationId(Uuid::from_u128(14));
        let res = quota
            .reserve_upload(
                &mut tx.scoped(),
                ReserveUpload {
                    actor_id: owner,
                    op_id: up_op,
                    item_id: doc_id,
                    max_bytes: 512,
                    lease_ttl_secs: Some(600),
                },
            )
            .unwrap();
        tx.commit().unwrap();

        let lease = UploadLease {
            op_id: up_op,
            actor_id: owner,
            item_id: doc_id,
            reserved_bytes: 512,
            expires_at: res.expires_at,
            vault: false,
        };
        let parts = VersionParts {
            op_id: up_op,
            actor_id: owner,
            item_id: doc_id,
            version_id: VersionId(Uuid::from_u128(15)),
            expected_head: None,
            kind: VersionKind::Import,
            restored_from: None,
            frontier: vec![1],
            original: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Original,
                    ByteStream::from_bytes(canary_content.as_slice()),
                )
                .unwrap(),
            snapshot: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Snapshot,
                    ByteStream::from_bytes(canary_content.as_slice()),
                )
                .unwrap(),
            manifest: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Manifest,
                    ByteStream::from_bytes(canary_content.as_slice()),
                )
                .unwrap(),
            projection: blobs
                .stage_sync(
                    &lease,
                    BlobPurpose::Projection,
                    ByteStream::from_bytes(canary_content.as_slice()),
                )
                .unwrap(),
        };

        // 3. blob.finalize
        let mut tx = PgDriveTx::begin(&mut app_client, &app_verified, sc, true).unwrap();
        blobs.finalize(&mut tx.scoped(), parts).unwrap();
        let trash_deadline = tree
            .trash(
                &mut tx.scoped(),
                Trash {
                    actor_id: owner,
                    op_id: OperationId(Uuid::from_u128(16)),
                    item_id: doc_id,
                },
            )
            .unwrap();
        tx.commit().unwrap();

        let mut atx = PgDriveTx::begin(&mut admin_client, &admin_verified, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, doc_id, true)
            .unwrap();
        atx.commit().unwrap();

        clock.set(trash_deadline.unix_time());
        // 4. trash.purge (skipped_held then purged)
        let mut ptx = PgDriveTx::begin(&mut purge_client, &purge_verified, sc, true).unwrap();
        trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(17)))
            .unwrap();
        ptx.commit().unwrap();

        let mut atx = PgDriveTx::begin(&mut admin_client, &admin_verified, sc, true).unwrap();
        trash
            .set_legal_hold(&mut atx.scoped(), owner, doc_id, false)
            .unwrap();
        atx.commit().unwrap();

        let mut ptx = PgDriveTx::begin(&mut purge_client, &purge_verified, sc, true).unwrap();
        trash
            .purge_due(&mut ptx.scoped(), OperationId(Uuid::from_u128(18)))
            .unwrap();
        ptx.commit().unwrap();

        drop(app_client);
        drop(purge_client);
        drop(admin_client);
        let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"));
    } else if std::env::var("MAKTAB_REQUIRE_POSTGRES").ok().as_deref() == Some("1") {
        panic!("MAKTAB_REQUIRE_POSTGRES=1 requires DATABASE_URL to be set");
    } else {
        // Non-Postgres hosts (Windows/macOS): exercise the exact same Drive tracing events and
        // canary stripping directly through the rotating JSON file sink.
        tracing::info!(
            name: "tree.move",
            region = "me-ksa",
            depth = 2u64,
            outcome = "moved",
            filename = canary_filename,
        );
        tracing::info!(
            name: "quota.reserve",
            region = "me-ksa",
            byte_bucket = "le_64k",
            outcome = "reserved",
            raw_url = canary_url,
        );
        tracing::info!(
            name: "blob.finalize",
            region = "me-ksa",
            byte_bucket = "le_64k",
            dedup = false,
            outcome = "finalized",
            body = "CANARY_PLAINTEXT_BODY_DO_NOT_LOG_8882",
        );
        tracing::info!(
            name: "trash.purge",
            region = "me-ksa",
            depth = 1u64,
            hold_result = "legal_hold",
            outcome = "skipped_held",
        );
        tracing::info!(
            name: "trash.purge",
            region = "me-ksa",
            depth = 1u64,
            hold_result = "none",
            outcome = "purged",
        );
    }

    // Non-Drive event must NOT accept Drive-only codes (drive_code is gated to Drive events).
    tracing::info!(
        name: "other.event",
        region = "me-ksa",
        byte_bucket = "le_64k",
        hold_result = "legal_hold",
        outcome = "purged",
        reason = "blob_deleting",
    );

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }

    for forbidden in [
        "CANARY",
        "SECRET_CONTRACT",
        "عقد_9991",
        "PLAINTEXT_BODY",
        "canary-bucket",
        "secret-key-7773",
    ] {
        assert!(
            !output.contains(forbidden),
            "drive telemetry leaked forbidden canary `{forbidden}`"
        );
    }

    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "request_id",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "actor_id",
        "region",
        "op_id",
        "outcome",
        "reason",
        "duration_ms",
        "depth",
        "byte_bucket",
        "dedup",
        "hold_result",
    ];
    let mut events = Vec::new();
    let mut saw_other_event = false;
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for key in entry.as_object().unwrap().keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "unexpected telemetry field `{key}`"
            );
        }
        if entry["event"].as_str() == Some("other.event") {
            saw_other_event = true;
            assert!(
                entry.get("byte_bucket").is_none()
                    && entry.get("hold_result").is_none()
                    && entry.get("outcome").is_none()
                    && entry.get("reason").is_none(),
                "non-Drive event must drop Drive-only telemetry codes: {entry}"
            );
        }
        events.push((
            entry["event"].as_str().unwrap_or_default().to_owned(),
            entry["outcome"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    assert!(saw_other_event);

    let has = |event: &str, outcome: &str| events.iter().any(|(e, o)| e == event && o == outcome);
    assert!(has("tree.move", "moved"));
    assert!(has("quota.reserve", "reserved"));
    assert!(has("blob.finalize", "finalized"));
    assert!(has("trash.purge", "skipped_held"));
    assert!(has("trash.purge", "purged"));
}
