//! Real PostgreSQL 16 integration tests for [`PgDriveStore`] (`S03-01` + `S06-01`).
//!
//! Runs against the shared CI PostgreSQL 16 instance specified by `DATABASE_URL` (`maktab_ci`
//! superuser for test DB creation & `apply_all_migrations`). When `MAKTAB_REQUIRE_POSTGRES=1`
//! (set in Linux CI `test-linux`), missing `DATABASE_URL` fails the test.
//!
//! Runtime posture verified:
//! - Applies all migrations strictly via `maktab_server::drive::pg::apply_all_migrations`
//!   (in `MIGRATIONS` order: `0401 -> 0402 -> 0501 -> 0601 -> 0602 -> 0603 -> 0301 -> 0802 ->
//!   0604_share_audit_regions -> 0605_storage -> 0606_quarantine_audit ->
//!   0607_restore_reconcile_fence -> 0608_tile_cleanup -> 0609_identity_restore ->
//!   0610_identity_restore_fence -> 0611_search_templates`).
//! - Provisions a `NOINHERIT NOSUPERUSER NOBYPASSRLS` runtime login granted ONLY
//!   `maktab_drive_app WITH INHERIT FALSE, SET TRUE` (platform single-role rule).
//! - Rejects privileged/invalid logins via `RolePosture::verify(DRIVE_APP_SERVICE_ROLE)`.
//! - Executes every transaction with `SET LOCAL ROLE maktab_drive_app` and
//!   `pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)` + `maktab.*` GUCs.
//! - Exercises composite FKs `(tenant_id, workspace_id, doc_id) -> drive_items`, workspace-private
//!   `blob_id`/`storage_mac`, forced RLS, `SELECT ... FOR UPDATE`, `ON CONFLICT DO NOTHING` nonces,
//!   two-phase finalize, committed vs abandoned GC, per-share revocation + WORM ledger, monotonic
//!   epoch trigger, prune-only `drive_prune_expired_nonces`, and audit immutability/fork triggers.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::blob_grant::{
    compute_parts_manifest_sha256, grant_token_hash, sha256_hex, verify_gc_ticket, Es256KeyPair,
};
use maktab_crypto::{base64url_encode, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::BlobPurpose;
use maktab_protocol::drive_gateway::{
    pending_finalize_ttl_secs, AuthorizeBlobRequest, BlobDenyReason, BlobMethod, BlobProofClaims,
    BlobRegion, BlobRepresentation, ByteInterval, CommitBlobRequest, ConfirmDeleteBlobRequest,
    GcSweepRequest, RolloutMode, StagedPartRef, CHANNEL_AUTH_HEADER, INTERNAL_AUTHORIZE_PATH,
    INTERNAL_COMMIT_PATH, INTERNAL_GC_CONFIRM_PATH, INTERNAL_GC_SWEEP_PATH,
    ORPHAN_SWEEP_MIN_GRACE_SECS,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, RequestId, TenantId, WorkspaceId,
};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::db::{
    RolePostureError, PIN_DRIVE_SEARCH_PATH_SQL, SET_DRIVE_ADMIN_ROLE_SQL, SET_DRIVE_APP_ROLE_SQL,
    SET_DRIVE_PURGE_ROLE_SQL,
};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest,
};
use maktab_server::drive::gateway::pg_store::{PgDriveStore, PgGatewayConnectError};
use maktab_server::drive::gateway::{
    verify_audit_chain, AccessGrantRow, BlobDocumentRow, DriveStore, GrantKeyRing,
    ObjectLockedLedgerSink, RevocationLedgerSink, RlsScope, GENESIS_AUDIT_HASH,
};
use maktab_server::drive::pg::apply_all_migrations;
use maktab_server::http::{Method, RequestHead};
use postgres::{Client, NoTls};
use std::sync::{mpsc, Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_secs()
}

const GATEWAY_LOGIN: &str = "maktab_test_gateway_login";
const GATEWAY_PURGE_LOGIN: &str = "maktab_test_gateway_purge_login";
const GATEWAY_ADMIN_LOGIN: &str = "maktab_test_gateway_admin_login";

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
    let (prefix, _) = base_url
        .rsplit_once('/')
        .expect("DATABASE_URL must contain /dbname");
    format!("{prefix}/{db_name}")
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

fn test_login_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random gateway password");
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn seed_drive_item(
    admin: &mut Client,
    tenant_id: TenantId,
    workspace_id: WorkspaceId,
    doc_id: DocumentId,
    owner_id: ActorId,
) {
    let root_id = Uuid::from_u128(doc_id.0.as_u128() ^ 0x00ff_ffff);
    let mut tx = admin.transaction().unwrap();
    tx.execute(
        "INSERT INTO organizations (tenant_id) VALUES ($1) ON CONFLICT DO NOTHING",
        &[&tenant_id.0],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
         VALUES ($1, $2, 'eu', 1073741824) ON CONFLICT DO NOTHING",
        &[&tenant_id.0, &workspace_id.0],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
         VALUES ($1, $2, $3, NULL, 'folder', 'Root', $4, 'standard')",
        &[&tenant_id.0, &workspace_id.0, &root_id, &owner_id.0],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
         VALUES ($1, $2, $3, $3, 0)",
        &[&tenant_id.0, &workspace_id.0, &root_id],
    )
    .unwrap();
    // A Vault file: the gateway's direct upload exercised below is for client-sealed
    // ciphertext only. A Standard item is written only through quarantine and served
    // only from a committed original (0606_quarantine_audit.sql), which this store test
    // does not stage.
    tx.execute(
        "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
         VALUES ($1, $2, $3, $4, 'file', 'contract.mks1', $5, 'vault')",
        &[&tenant_id.0, &workspace_id.0, &doc_id.0, &root_id, &owner_id.0],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
         VALUES ($1, $2, $3, $4, 1), ($1, $2, $4, $4, 0)",
        &[&tenant_id.0, &workspace_id.0, &root_id, &doc_id.0],
    )
    .unwrap();
    tx.commit().unwrap();
}

#[test]
fn pg_drive_store_enforces_posture_rls_fks_triggers_worm_ledger_and_two_phase_finalize() {
    let Some(base_url) = base_database_url() else {
        return;
    };

    let db_name = "maktab_s03_01_gateway";
    let db_url = with_db_name(&base_url, db_name);
    let pass = test_login_pass();
    let runtime_dsn = role_url(&base_url, GATEWAY_LOGIN, pass, db_name);
    let purge_runtime_dsn = role_url(&base_url, GATEWAY_PURGE_LOGIN, pass, db_name);
    let admin_runtime_dsn = role_url(&base_url, GATEWAY_ADMIN_LOGIN, pass, db_name);

    {
        let mut admin = Client::connect(&base_url, NoTls).unwrap();
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .unwrap();
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .unwrap();
    }

    let tenant_a = TenantId(Uuid::from_u128(0xa100_0001));
    let tenant_b = TenantId(Uuid::from_u128(0xb200_0002));
    let ws_a = WorkspaceId(Uuid::from_u128(0xa200_0001));
    let doc_a = DocumentId(Uuid::from_u128(0xa300_0001));
    let missing_doc = DocumentId(Uuid::from_u128(0xa300_ffff));
    let owner_a = ActorId(Uuid::from_u128(0xa400_0001));
    let share_actor = ActorId(Uuid::from_u128(0xa400_0002));

    {
        let mut migrator = Client::connect(&db_url, NoTls).unwrap();
        // Apply ALL regional migrations via the single ordered `apply_all_migrations` runner.
        apply_all_migrations(&mut migrator).expect("apply_all_migrations");

        // Provision NOINHERIT single-role runtime logins (`WITH INHERIT FALSE, SET TRUE`)
        // for `maktab_drive_app`, `maktab_drive_purge`, and `maktab_drive_admin`.
        migrator
            .batch_execute(&format!(
                "DO $$ BEGIN \
                    BEGIN CREATE ROLE {GATEWAY_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' \
                          NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {GATEWAY_LOGIN} NOINHERIT PASSWORD '{pass}' \
                       NOBYPASSRLS NOCREATEROLE NOCREATEDB; \
                 GRANT maktab_drive_app TO {GATEWAY_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {GATEWAY_LOGIN}; \
                 DO $$ BEGIN \
                    BEGIN CREATE ROLE {GATEWAY_PURGE_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' \
                          NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {GATEWAY_PURGE_LOGIN} NOINHERIT PASSWORD '{pass}' \
                       NOBYPASSRLS NOCREATEROLE NOCREATEDB; \
                 GRANT maktab_drive_purge TO {GATEWAY_PURGE_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {GATEWAY_PURGE_LOGIN}; \
                 DO $$ BEGIN \
                    BEGIN CREATE ROLE {GATEWAY_ADMIN_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' \
                          NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {GATEWAY_ADMIN_LOGIN} NOINHERIT PASSWORD '{pass}' \
                       NOBYPASSRLS NOCREATEROLE NOCREATEDB; \
                 GRANT maktab_drive_admin TO {GATEWAY_ADMIN_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {GATEWAY_ADMIN_LOGIN};"
            ))
            .unwrap();

        seed_drive_item(&mut migrator, tenant_a, ws_a, doc_a, owner_a);
    }

    let regional_root = SecretBytes::random(&OsRandom, 32).unwrap();
    let ledger = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu));

    // 0. Posture guard: superuser login MUST be refused by `RolePosture::verify(DRIVE_APP_SERVICE_ROLE)`
    //    AND `with_gc_connection` MUST refuse superuser / non-purge logins (`DRIVE_PURGE_SERVICE_ROLE`).
    assert!(matches!(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &db_url,
            regional_root.clone(),
            ledger.clone()
        ),
        Err(PgGatewayConnectError::Posture(RolePostureError::Privileged))
    ));
    assert!(matches!(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &runtime_dsn,
            regional_root.clone(),
            ledger.clone(),
        )
        .unwrap()
        .with_gc_connection(&db_url),
        Err(PgGatewayConnectError::Posture(RolePostureError::Privileged))
    ));
    assert!(matches!(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &runtime_dsn,
            regional_root.clone(),
            ledger.clone(),
        )
        .unwrap()
        .with_gc_connection(&runtime_dsn),
        Err(PgGatewayConnectError::Posture(_))
    ));

    // Connect as the verified NOINHERIT single-role app + purge runtime logins!
    let pg_store = Arc::new(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &runtime_dsn,
            regional_root.clone(),
            ledger.clone(),
        )
        .unwrap()
        .with_gc_connection(&purge_runtime_dsn)
        .unwrap()
        // This suite drives the gateway's own access rows by hand. Every other store gets
        // them from the Drive ACL (`with_acl_authority`).
        .standalone(),
    );
    // Before the region row exists, `grant_epoch()` MUST fail closed (`AuthorityUnavailable`),
    // never silently fall back to epoch 1!
    assert_eq!(
        pg_store.grant_epoch(),
        Err(BlobDenyReason::AuthorityUnavailable)
    );
    pg_store
        .ensure_region_epoch(RolloutMode::Enabled, true)
        .unwrap();
    assert_eq!(pg_store.grant_epoch(), Ok(1));

    // Anchor clock 1200 s (20 min) before wall-clock `now()` so early grants/nonces expire
    // naturally AND early orphan published objects exceed `ORPHAN_SWEEP_MIN_GRACE_SECS` (905 s)
    // in PostgreSQL wall-clock time while fresh grants at `now()` remain live.
    let base_wall = now_unix_secs();
    let clock = Arc::new(ManualClock::new(UnixTime(base_wall.saturating_sub(1200))));
    let signing = Es256KeyPair::generate(&OsRandom, "pg-eu-k1").unwrap();
    let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
    let channel_secret = base64url_encode(&OsRandom.generate(32).unwrap());

    let issuer = BlobGrantIssuer::new(
        HomeRegion::Eu,
        keys.clone(),
        pg_store.clone(),
        clock.clone(),
        Arc::new(OsRandom),
    )
    .unwrap();
    let authorizer = BlobAuthorizer::new(
        HomeRegion::Eu,
        SecretBytes::from_slice(channel_secret.as_bytes()),
        keys.clone(),
        pg_store.clone(),
        clock.clone(),
    )
    .unwrap();

    let scope_a = RlsScope {
        tenant_id: tenant_a,
        workspace_id: ws_a,
        region: HomeRegion::Eu,
    };
    let scope_b = RlsScope {
        tenant_id: tenant_b,
        workspace_id: ws_a,
        region: HomeRegion::Eu,
    };
    let ws_keys = WorkspaceBlobKeys::derive_from_regional_root(
        HomeRegion::Eu,
        tenant_a,
        ws_a,
        &regional_root,
    )
    .unwrap();

    // 0b. Composite FK `(tenant_id, workspace_id, doc_id) -> drive_items` rejects orphan doc_id,
    //     and `home_region IN ('eu', 'us')` CHECK rejects `me-ksa` rows!
    assert!(pg_store
        .upsert_document(&BlobDocumentRow {
            tenant_id: tenant_a,
            workspace_id: ws_a,
            doc_id: doc_a,
            object_version: String::from("ver-ksa-forbidden"),
            home_region: HomeRegion::MeKsa,
            blob_id: ws_keys.compute_blob_id(BlobPurpose::Original, b"ksa"),
            storage_mac: ws_keys.compute_storage_mac(b"ksa"),
            total_bytes: 64,
            watermarked_tile_blob_id: None,
            watermarked_tile_storage_mac: None,
            watermarked_tile_bytes: None,
        })
        .is_err());
    assert!(pg_store
        .upsert_document(&BlobDocumentRow {
            tenant_id: tenant_a,
            workspace_id: ws_a,
            doc_id: missing_doc,
            object_version: String::from("ver-orphan"),
            home_region: HomeRegion::Eu,
            blob_id: ws_keys.compute_blob_id(BlobPurpose::Original, b"orphan"),
            storage_mac: ws_keys.compute_storage_mac(b"orphan"),
            total_bytes: 64,
            watermarked_tile_blob_id: None,
            watermarked_tile_storage_mac: None,
            watermarked_tile_bytes: None,
        })
        .is_err());

    pg_store
        .upsert_document(&BlobDocumentRow {
            tenant_id: tenant_a,
            workspace_id: ws_a,
            doc_id: doc_a,
            object_version: String::from("ver-pg-1"),
            home_region: HomeRegion::Eu,
            blob_id: ws_keys.compute_blob_id(BlobPurpose::Original, b"initial"),
            storage_mac: ws_keys.compute_storage_mac(b"initial-mks1"),
            total_bytes: 2048,
            watermarked_tile_blob_id: Some(
                ws_keys.compute_blob_id(BlobPurpose::Projection, b"tile"),
            ),
            watermarked_tile_storage_mac: Some(ws_keys.compute_storage_mac(b"tile")),
            watermarked_tile_bytes: Some(512),
        })
        .unwrap();
    pg_store
        .upsert_access_grant(&AccessGrantRow {
            tenant_id: tenant_a,
            workspace_id: ws_a,
            doc_id: doc_a,
            subject_id: String::from("owner:pg-1"),
            actor_id: owner_a,
            role: DocumentRole::Owner,
            view_only: false,
            generation: 1,
            revoked: false,
            share_expires_at: None,
        })
        .unwrap();
    pg_store
        .upsert_access_grant(&AccessGrantRow {
            tenant_id: tenant_a,
            workspace_id: ws_a,
            doc_id: doc_a,
            subject_id: String::from("share:pg-link-1"),
            actor_id: share_actor,
            role: DocumentRole::Editor,
            view_only: false,
            generation: 1,
            revoked: false,
            share_expires_at: None,
        })
        .unwrap();

    // 1. Real forced RLS: tenant B cannot read tenant A's document.
    assert!(pg_store
        .read_document_and_grant_rls(&scope_b, doc_a, "owner:pg-1")
        .unwrap()
        .is_none());
    assert!(pg_store
        .read_document_and_grant_rls(&scope_a, doc_a, "owner:pg-1")
        .unwrap()
        .is_some());

    // 2. Real two-phase upload -> prepare -> commit -> GET + committed parts never expired.
    let client_key = Es256KeyPair::generate(&OsRandom, "pg-client").unwrap();
    let range = ByteInterval::new(0, 1023).unwrap();
    let part_sha = sha256_hex(b"pg-part-0");
    let owner_caller = AuthenticatedCaller {
        request_id: RequestId(Uuid::from_u128(1)),
        scope: scope_a,
        actor_id: owner_a,
        subject_id: String::from("owner:pg-1"),
    };
    let head = |path: &str| {
        RequestHead::new(Method::Post, path)
            .with_header("host", HomeRegion::Eu.hostname())
            .with_header(CHANNEL_AUTH_HEADER, &channel_secret)
    };
    let proof_for = |method: BlobMethod, grant_token: &str, jti: &str| {
        client_key
            .sign_blob_proof(&BlobProofClaims {
                jti: String::from(jti),
                htm: String::from(method.http_method()),
                htu: BlobRegion::Eu.blob_url(method),
                iat: clock.now(),
                grant_hash: grant_token_hash(grant_token),
            })
            .unwrap()
    };

    let put_grant = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: Some(part_sha.clone()),
                upload_id: Some(String::from("pg-up-1")),
                target_version: Some(String::from("ver-pg-2")),
            },
        )
        .unwrap();
    let put_proof = proof_for(BlobMethod::PutPart, &put_grant.grant_token, "pg-p-put");
    let put_auth = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(100).to_string(),
            region: BlobRegion::Eu,
            grant_token: put_grant.grant_token.clone(),
            proof_token: put_proof.clone(),
            http_method: String::from("PUT"),
            range: Some(range),
            content_length: Some(1024),
            content_sha256: Some(part_sha.clone()),
            staged_parts: None,
        },
    );
    assert!(put_auth.allowed);
    assert!(put_auth
        .storage_key
        .as_deref()
        .unwrap()
        .starts_with(&format!("workspaces/{}/staged/", ws_a.0)));

    // Atomic `ON CONFLICT DO NOTHING` rejects replayed nonce immediately!
    let replay = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(101).to_string(),
            region: BlobRegion::Eu,
            grant_token: put_grant.grant_token,
            proof_token: put_proof,
            http_method: String::from("PUT"),
            range: Some(range),
            content_length: Some(1024),
            content_sha256: Some(part_sha.clone()),
            staged_parts: None,
        },
    );
    assert!(!replay.allowed);
    assert_eq!(replay.reason, BlobDenyReason::ReplayedNonce);

    // Stage one uncommitted abandoned part too.
    let _abandoned = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: Some(part_sha.clone()),
                upload_id: Some(String::from("pg-up-abandoned")),
                target_version: Some(String::from("ver-pg-abandoned")),
            },
        )
        .unwrap();

    let parts = vec![StagedPartRef {
        part_index: 0,
        range,
        sha256: part_sha,
    }];
    let manifest_sha = compute_parts_manifest_sha256(&parts);
    let fin_decision = Uuid::from_u128(102).to_string();
    let fin_grant = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: Some(manifest_sha.clone()),
                upload_id: Some(String::from("pg-up-1")),
                target_version: Some(String::from("ver-pg-2")),
            },
        )
        .unwrap();
    let fin_proof = proof_for(
        BlobMethod::FinalizeUpload,
        &fin_grant.grant_token,
        "pg-p-fin",
    );
    let prep = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: fin_decision.clone(),
            region: BlobRegion::Eu,
            grant_token: fin_grant.grant_token,
            proof_token: fin_proof,
            http_method: String::from("POST"),
            range: None,
            content_length: None,
            content_sha256: None,
            staged_parts: Some(parts),
        },
    );
    assert!(prep.allowed);
    assert_eq!(
        prep.finalize_expires_at,
        Some(clock.now().plus(pending_finalize_ttl_secs(1)))
    );
    let published_key = prep.storage_key.unwrap();
    assert!(published_key.starts_with(&format!("workspaces/{}/blobs/", ws_a.0)));

    // Also prepare a second finalize whose Phase-2 commit never arrives (simulating commit failure
    // after multipart complete), so `drive_sweep_orphaned_published_objects` can sweep ONLY it.
    let orphan_sha = sha256_hex(b"pg-orphan-published");
    let orphan_put = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: Some(orphan_sha.clone()),
                upload_id: Some(String::from("pg-up-orphan-pub")),
                target_version: Some(String::from("ver-pg-orphan-pub")),
            },
        )
        .unwrap();
    let orphan_put_proof = proof_for(
        BlobMethod::PutPart,
        &orphan_put.grant_token,
        "pg-p-orphan-put",
    );
    assert!(
        authorizer
            .handle_authorize(
                &head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(190).to_string(),
                    region: BlobRegion::Eu,
                    grant_token: orphan_put.grant_token,
                    proof_token: orphan_put_proof,
                    http_method: String::from("PUT"),
                    range: Some(range),
                    content_length: Some(1024),
                    content_sha256: Some(orphan_sha.clone()),
                    staged_parts: None,
                },
            )
            .allowed
    );
    let orphan_parts = vec![StagedPartRef {
        part_index: 0,
        range,
        sha256: orphan_sha,
    }];
    let orphan_manifest = compute_parts_manifest_sha256(&orphan_parts);
    let orphan_fin = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: Some(orphan_manifest),
                upload_id: Some(String::from("pg-up-orphan-pub")),
                target_version: Some(String::from("ver-pg-orphan-pub")),
            },
        )
        .unwrap();
    let orphan_fin_proof = proof_for(
        BlobMethod::FinalizeUpload,
        &orphan_fin.grant_token,
        "pg-p-orphan-fin",
    );
    let orphan_prep = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(191).to_string(),
            region: BlobRegion::Eu,
            grant_token: orphan_fin.grant_token,
            proof_token: orphan_fin_proof,
            http_method: String::from("POST"),
            range: None,
            content_length: None,
            content_sha256: None,
            staged_parts: Some(orphan_parts),
        },
    );
    assert!(orphan_prep.allowed);
    let orphan_pub_key = orphan_prep.storage_key.unwrap();

    let commit = authorizer.handle_commit(
        &head(INTERNAL_COMMIT_PATH),
        &CommitBlobRequest {
            decision_id: fin_decision,
            region: BlobRegion::Eu,
            storage_key: published_key.clone(),
            total_bytes: 1024,
            manifest_sha256: manifest_sha,
        },
    );
    assert!(commit.committed);
    assert_eq!(commit.object_version.as_deref(), Some("ver-pg-2"));

    // Subsequent GET authorizes the EXACT `workspaces/{ws}/blobs/{storage_mac}` key!
    let get_grant = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let get_proof = proof_for(BlobMethod::Get, &get_grant.grant_token, "pg-p-get");
    let get_auth = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(103).to_string(),
            region: BlobRegion::Eu,
            grant_token: get_grant.grant_token,
            proof_token: get_proof,
            http_method: String::from("GET"),
            range: Some(range),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(get_auth.allowed);
    assert_eq!(
        get_auth.storage_key.as_deref(),
        Some(published_key.as_str())
    );

    // Committed part MUST NOT expire; only the 2 uncommitted parts (`pg-up-abandoned` +
    // uncommitted `pg-up-orphan-pub`) expire!
    // Before 905 s grace elapses relative to `clock.now()`, sweep MUST return empty even with grace=0.
    assert!(authorizer
        .sweep_orphaned_published_objects(&scope_a, 0, 100)
        .unwrap()
        .is_empty());

    clock.advance(16 * 60);
    let expired = pg_store
        .expire_abandoned_parts_for_scope(&scope_a, clock.now())
        .unwrap();
    assert_eq!(expired.len(), 2);

    // Stage 1: regional cron `POST /internal/blob/gc/sweep` discovers candidate scopes via
    // `drive_list_gc_candidate_scopes` (run under `maktab_drive_purge` -> SECURITY DEFINER
    // owned by `maktab_drive_gc`), marks ONLY `orphan_pub_key` with `pending_delete_at`, and
    // mints an asymmetric ES256-signed deletion ticket using `GrantKeyRing`.
    let sweep_resp = authorizer
        .handle_gc_sweep(
            &head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(1910).to_string(),
                region: BlobRegion::Eu,
                tenant_id: None,
                workspace_id: None,
                limit: 64,
            },
        )
        .unwrap();
    assert_eq!(sweep_resp.tickets.len(), 1);
    let orphan_ticket = sweep_resp.tickets[0].clone();
    let (_kid, orphan_claims) = verify_gc_ticket(
        &orphan_ticket.ticket_token,
        keys.read().unwrap().verify_keys(),
    )
    .expect("PG sweep ticket must verify under GrantKeyRing ES256 key");
    assert_eq!(orphan_claims.storage_key, orphan_pub_key);
    assert_eq!(orphan_claims.tenant_id, tenant_a);
    assert_eq!(orphan_claims.workspace_id, ws_a);
    assert!(authorizer
        .sweep_orphaned_published_objects(&scope_a, 0, 100)
        .unwrap()
        .is_empty());

    // Verify `maktab_drive_app` holds ZERO EXECUTE privilege on any GC function (no cross-tenant oracle).
    for gc_call in [
        "SELECT * FROM drive_list_gc_candidate_scopes(now() - interval '905 seconds', 10)",
        "SELECT * FROM drive_sweep_orphaned_published_objects(now() - interval '905 seconds', 10)",
        "SELECT drive_confirm_published_object_deleted('k', now())",
    ] {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        assert!(
            tx.query(gc_call, &[]).is_err(),
            "maktab_drive_app must not execute `{gc_call}`"
        );
    }

    // Verify setting `maktab.gc_scope_scan = 'on'` with empty tenant/workspace GUCs as EITHER
    // `maktab_drive_app` or `maktab_drive_purge` cannot read any rows from the three tables
    // (returns permission denied or 0 rows — cross-tenant scan policy is strictly `maktab_drive_gc`).
    for (role_label, dsn, set_role_sql) in [
        ("maktab_drive_app", &runtime_dsn, SET_DRIVE_APP_ROLE_SQL),
        (
            "maktab_drive_purge",
            &purge_runtime_dsn,
            SET_DRIVE_PURGE_ROLE_SQL,
        ),
    ] {
        for table in [
            "drive_published_objects",
            "drive_blob_authorizations",
            "drive_pending_finalizes",
        ] {
            let mut chk = Client::connect(dsn, NoTls).unwrap();
            let mut tx = chk.transaction().unwrap();
            tx.batch_execute(set_role_sql).unwrap();
            tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            tx.query_one(
                "SELECT pg_catalog.set_config('maktab.tenant_id', '', true), \
                        pg_catalog.set_config('maktab.workspace_id', '', true), \
                        pg_catalog.set_config('maktab.gc_scope_scan', 'on', true)",
                &[],
            )
            .unwrap();
            match tx.query_one(&format!("SELECT count(*) FROM {table}"), &[]) {
                Err(_) => {} // permission denied — expected for `maktab_drive_purge`
                Ok(row) => {
                    let count: i64 = row.get(0);
                    assert_eq!(
                        count, 0,
                        "{role_label} with maktab.gc_scope_scan='on' must see 0 rows in {table}"
                    );
                }
            }
        }
    }

    // Verify role-bound `maktab_drive_gc` protections on `drive_published_objects`:
    // 1. Row still exists with `pending_delete_at IS NOT NULL`.
    // 2. `maktab_drive_app` cannot INSERT a row with non-NULL `pending_delete_at` (BEFORE INSERT trigger).
    // 3. `maktab_drive_app` cannot UPDATE `pending_delete_at` (ACL revoked + trigger requires `maktab_drive_gc`).
    // 4. `maktab_drive_app` cannot UPDATE `created_at` (trigger forbids immutable edits) or DELETE directly.
    // 5. `maktab_drive_app` cannot call `drive_admin_clear_pending_delete`.
    {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
        let marked: bool = tx
            .query_one(
                "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects WHERE storage_key = $1",
                &[&orphan_pub_key],
            )
            .unwrap()
            .get(0);
        assert!(marked);
        assert!(tx
            .execute(
                "UPDATE drive_published_objects SET created_at = now() WHERE storage_key = $1",
                &[&orphan_pub_key],
            )
            .is_err());
    }
    {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
        let premarked_mac = ws_keys.compute_storage_mac(b"premarked-insert-forbidden");
        let premarked_key = ws_keys.storage_object_key(&premarked_mac);
        assert!(tx
            .execute(
                "INSERT INTO drive_published_objects \
                 (tenant_id, workspace_id, storage_mac, storage_key, created_at, pending_delete_at) \
                 VALUES ($1, $2, $3, $4, now(), now())",
                &[&tenant_a.0, &ws_a.0, &premarked_mac.as_bytes().as_slice(), &premarked_key],
            )
            .is_err());
    }
    {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
        assert!(tx
            .execute(
                "UPDATE drive_published_objects SET pending_delete_at = now() WHERE storage_key = $1",
                &[&published_key],
            )
            .is_err());
    }
    {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
        assert!(tx
            .execute(
                "DELETE FROM drive_published_objects WHERE storage_key = $1",
                &[&orphan_pub_key],
            )
            .is_err());
    }
    {
        let mut chk = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut tx = chk.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        assert!(tx
            .query_one(
                "SELECT drive_admin_clear_pending_delete($1, true)",
                &[&orphan_pub_key],
            )
            .is_err());
    }
    // Under `maktab_drive_admin`:
    // - Calling without `p_r2_head_verified = true` MUST fail (operator must HEAD R2 first).
    // - Calling with `p_r2_head_verified = true` while a GC ticket could still be live
    //   (`pending_delete_at > now() - interval '307 seconds'`) MUST ALSO fail!
    {
        let mut adm = Client::connect(&admin_runtime_dsn, NoTls).unwrap();
        let mut tx = adm.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_ADMIN_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        assert!(tx
            .query_one(
                "SELECT drive_admin_clear_pending_delete($1, false)",
                &[&orphan_pub_key],
            )
            .is_err());
    }
    {
        let mut adm = Client::connect(&admin_runtime_dsn, NoTls).unwrap();
        let mut tx = adm.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_ADMIN_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
        assert!(tx
            .query_one(
                "SELECT drive_admin_clear_pending_delete($1, true)",
                &[&orphan_pub_key],
            )
            .is_err());
    }

    // Stage 2: confirm requires exact `pending_delete_at` equality; wrong timestamp or unmarked
    // live key returns false (HTTP 409 Conflict via `handle_confirm_delete`), valid ES256 ticket
    // deletes the row (HTTP 200), and replay confirm returns HTTP 409 Conflict!
    assert!(!authorizer
        .confirm_published_object_deleted(
            &scope_a,
            &orphan_pub_key,
            orphan_claims.pending_delete_at.plus(1)
        )
        .unwrap());
    assert!(!authorizer
        .confirm_published_object_deleted(&scope_a, &published_key, orphan_claims.pending_delete_at)
        .unwrap());
    let ok_confirm = authorizer.handle_confirm_delete(
        &head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(1911).to_string(),
            region: BlobRegion::Eu,
            ticket_token: orphan_ticket.ticket_token.clone(),
        },
    );
    assert!(ok_confirm.confirmed);
    assert_eq!(ok_confirm.http_status(), 200);
    let conflict_confirm = authorizer.handle_confirm_delete(
        &head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(1912).to_string(),
            region: BlobRegion::Eu,
            ticket_token: orphan_ticket.ticket_token,
        },
    );
    assert!(!conflict_confirm.confirmed);
    assert_eq!(conflict_confirm.http_status(), 409);

    // 2a-bis. Verify `drive_list_gc_candidate_scopes` excludes workspaces with ONLY live
    // referenced objects and orders true orphan workspaces strictly by `min(o.created_at) ASC`.
    {
        let ws_older_orphan = WorkspaceId(Uuid::from_u128(0xc200_0001));
        let ws_newer_orphan = WorkspaceId(Uuid::from_u128(0xc200_0002));
        let doc_older = DocumentId(Uuid::from_u128(0xc300_0001));
        let doc_newer = DocumentId(Uuid::from_u128(0xc300_0002));
        let mut migrator = Client::connect(&db_url, NoTls).unwrap();
        seed_drive_item(&mut migrator, tenant_b, ws_older_orphan, doc_older, owner_a);
        seed_drive_item(&mut migrator, tenant_b, ws_newer_orphan, doc_newer, owner_a);

        let keys_older = WorkspaceBlobKeys::derive_from_regional_root(
            HomeRegion::Eu,
            tenant_b,
            ws_older_orphan,
            &regional_root,
        )
        .unwrap();
        let keys_newer = WorkspaceBlobKeys::derive_from_regional_root(
            HomeRegion::Eu,
            tenant_b,
            ws_newer_orphan,
            &regional_root,
        )
        .unwrap();
        let older_mac = keys_older.compute_storage_mac(b"pg-cand-older");
        let older_key = keys_older.storage_object_key(&older_mac);
        let newer_mac = keys_newer.compute_storage_mac(b"pg-cand-newer");
        let newer_key = keys_newer.storage_object_key(&newer_mac);

        // Insert `ws_newer_orphan` first with a NEWER `created_at` (-2h), then `ws_older_orphan`
        // with an OLDER `created_at` (-3h). `scope_a` still has live `published_key` only.
        for (ws_id, mac_bytes, key, age_sql) in [
            (
                ws_newer_orphan,
                newer_mac.as_bytes().as_slice(),
                &newer_key,
                "now() - interval '2 hours'",
            ),
            (
                ws_older_orphan,
                older_mac.as_bytes().as_slice(),
                &older_key,
                "now() - interval '3 hours'",
            ),
        ] {
            let mut app_conn = Client::connect(&runtime_dsn, NoTls).unwrap();
            let mut tx = app_conn.transaction().unwrap();
            tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
            tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = tenant_b.0.to_string();
            let w_s = ws_id.0.to_string();
            tx.query_one(
                "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                        pg_catalog.set_config('maktab.workspace_id', $2, true), \
                        pg_catalog.set_config('maktab.region', 'eu', true)",
                &[&t_s, &w_s],
            )
            .unwrap();
            tx.execute(
                &format!(
                    "INSERT INTO drive_published_objects \
                     (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                     VALUES ($1, $2, $3, $4, {age_sql})"
                ),
                &[&tenant_b.0, &ws_id.0, &mac_bytes, key],
            )
            .unwrap();
            tx.commit().unwrap();
        }

        let cutoff = UnixTime(now_unix_secs().saturating_sub(ORPHAN_SWEEP_MIN_GRACE_SECS));
        let candidate_scopes = pg_store
            .list_gc_candidate_scopes(cutoff, clock.now(), 100)
            .unwrap();
        assert_eq!(
            candidate_scopes,
            vec![
                RlsScope {
                    tenant_id: tenant_b,
                    workspace_id: ws_older_orphan,
                    region: HomeRegion::Eu,
                },
                RlsScope {
                    tenant_id: tenant_b,
                    workspace_id: ws_newer_orphan,
                    region: HomeRegion::Eu,
                },
            ],
            "candidate scopes must exclude live-only `scope_a` and order by oldest effective timestamp ASC"
        );

        // Non-starvation on PostgreSQL 16: sweep ONLY `ws_older_orphan` (`limit: 1`) and do NOT
        // confirm it (simulating persistent confirm failures). Backdate its `pending_delete_at`
        // to `-1h` (past 905s grace so it is re-eligible, yet newer than `ws_newer_orphan`'s `-2h`
        // `created_at`). `GREATEST(created_at, COALESCE(pending_delete_at, '-infinity'))` must
        // rotate stuck `ws_older_orphan` behind `ws_newer_orphan` so `ws_newer_orphan` gets a ticket!
        let stuck_sweep = authorizer
            .handle_gc_sweep(
                &head(INTERNAL_GC_SWEEP_PATH),
                &GcSweepRequest {
                    decision_id: Uuid::from_u128(1913).to_string(),
                    region: BlobRegion::Eu,
                    tenant_id: None,
                    workspace_id: None,
                    limit: 1,
                },
            )
            .unwrap();
        assert_eq!(stuck_sweep.tickets.len(), 1);
        let (_, stuck_claims) = verify_gc_ticket(
            &stuck_sweep.tickets[0].ticket_token,
            keys.read().unwrap().verify_keys(),
        )
        .unwrap();
        assert_eq!(stuck_claims.storage_key, older_key);
        assert_eq!(stuck_claims.aud, BlobRegion::Eu.gc_ticket_audience());
        {
            let mut super_conn = Client::connect(&db_url, NoTls).unwrap();
            let mut tx_age = super_conn.transaction().unwrap();
            tx_age
                .batch_execute(
                    "ALTER TABLE public.drive_published_objects \
                     DISABLE TRIGGER drive_published_objects_protect_immutable_trg",
                )
                .unwrap();
            tx_age
                .execute(
                    "UPDATE public.drive_published_objects \
                        SET pending_delete_at = pg_catalog.now() - interval '1 hour' \
                      WHERE storage_key = $1",
                    &[&older_key],
                )
                .unwrap();
            tx_age
                .batch_execute(
                    "ALTER TABLE public.drive_published_objects \
                     ENABLE TRIGGER drive_published_objects_protect_immutable_trg",
                )
                .unwrap();
            tx_age.commit().unwrap();
        }
        let rotated_scopes = pg_store
            .list_gc_candidate_scopes(cutoff, clock.now(), 100)
            .unwrap();
        assert_eq!(
            rotated_scopes,
            vec![
                RlsScope {
                    tenant_id: tenant_b,
                    workspace_id: ws_newer_orphan,
                    region: HomeRegion::Eu,
                },
                RlsScope {
                    tenant_id: tenant_b,
                    workspace_id: ws_older_orphan,
                    region: HomeRegion::Eu,
                },
            ],
            "stuck ws_older_orphan must rotate behind untouched ws_newer_orphan"
        );
        // With `limit: 1`, untouched `ws_newer_orphan` gets its ticket first!
        let fair_sweep = authorizer
            .handle_gc_sweep(
                &head(INTERNAL_GC_SWEEP_PATH),
                &GcSweepRequest {
                    decision_id: Uuid::from_u128(1914).to_string(),
                    region: BlobRegion::Eu,
                    tenant_id: None,
                    workspace_id: None,
                    limit: 1,
                },
            )
            .unwrap();
        assert_eq!(fair_sweep.tickets.len(), 1);
        let (_, fair_claims) = verify_gc_ticket(
            &fair_sweep.tickets[0].ticket_token,
            keys.read().unwrap().verify_keys(),
        )
        .unwrap();
        assert_eq!(fair_claims.storage_key, newer_key);
        assert!(
            authorizer
                .handle_confirm_delete(
                    &head(INTERNAL_GC_CONFIRM_PATH),
                    &ConfirmDeleteBlobRequest {
                        decision_id: Uuid::from_u128(1915).to_string(),
                        region: BlobRegion::Eu,
                        ticket_token: fair_sweep.tickets[0].ticket_token.clone(),
                    },
                )
                .confirmed
        );
        // Clean up `ws_older_orphan` via sweep + confirm so later tests start clean.
        let cleanup_sweep = authorizer
            .handle_gc_sweep(
                &head(INTERNAL_GC_SWEEP_PATH),
                &GcSweepRequest {
                    decision_id: Uuid::from_u128(1916).to_string(),
                    region: BlobRegion::Eu,
                    tenant_id: None,
                    workspace_id: None,
                    limit: 64,
                },
            )
            .unwrap();
        assert_eq!(cleanup_sweep.tickets.len(), 1);
        assert!(
            authorizer
                .handle_confirm_delete(
                    &head(INTERNAL_GC_CONFIRM_PATH),
                    &ConfirmDeleteBlobRequest {
                        decision_id: Uuid::from_u128(1917).to_string(),
                        region: BlobRegion::Eu,
                        ticket_token: cleanup_sweep.tickets[0].ticket_token.clone(),
                    },
                )
                .confirmed
        );
    }

    // 2b. Two-session PostgreSQL concurrency tests for sweep vs concurrent finalize of same content.
    let bind_scope = |tx: &mut postgres::Transaction<'_>| {
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
    };
    let bind_purge_scope = |tx: &mut postgres::Transaction<'_>| {
        tx.batch_execute(SET_DRIVE_PURGE_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let t_s = tenant_a.0.to_string();
        let w_s = ws_a.0.to_string();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'eu', true)",
            &[&t_s, &w_s],
        )
        .unwrap();
    };
    let wait_for_blocked_lock = |admin_dsn: &str, target_pid: i32| {
        let mut admin = Client::connect(admin_dsn, NoTls).unwrap();
        for _ in 0..200 {
            let blocked: bool = admin
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = $1 AND NOT granted)",
                    &[&target_pid],
                )
                .unwrap()
                .get(0);
            if blocked {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for backend pid {target_pid} to block on a PostgreSQL lock");
    };

    // Race A (P2 exact MVCC pre-commit snapshot interleaving):
    // 1. Install a test-only restrictive SELECT RLS policy with an advisory-lock barrier on
    //    `drive_published_objects` (zero test hooks in production migration SQL).
    // 2. Session 1 holds session advisory lock 99887766, runs Finalize (`FOR KEY SHARE` +
    //    `INSERT INTO drive_pending_finalizes`), NOT committed yet.
    // 3. Session 2 starts `drive_sweep_orphaned_published_objects` -> takes Statement 1's MVCC
    //    snapshot BEFORE Session 1 commits, then blocks on advisory lock 99887766.
    // 4. Session 1 commits (row is now unlocked and unchanged -> `TM_Ok`, no EPQ) and releases
    //    advisory lock 99887766.
    // 5. Session 2 resumes Statement 1 under its stale pre-commit snapshot (passes Statement 1's
    //    `NOT EXISTS`, acquires `FOR UPDATE` on `race_mac_a`), then enters Statement 2 with a
    //    FRESH READ COMMITTED snapshot -> sees the committed `drive_pending_finalizes` row ->
    //    returns empty and leaves `pending_delete_at IS NULL`!
    let race_mac_a = ws_keys.compute_storage_mac(b"pg-race-a-mvcc-snapshot");
    let race_blob_a = ws_keys.compute_blob_id(BlobPurpose::Original, b"pg-race-a-mvcc-snapshot");
    let race_key_a = ws_keys.storage_object_key(&race_mac_a);
    let race_mac_a_bytes = race_mac_a.as_bytes().as_slice();
    let race_blob_a_bytes = race_blob_a.as_bytes().as_slice();
    let race_mac_a_hex: String = race_mac_a
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    {
        let mut super_conn = Client::connect(&db_url, NoTls).unwrap();
        super_conn
            .batch_execute(
                "CREATE FUNCTION public._test_sweep_barrier(p_mac bytea) RETURNS boolean \
                 LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$ \
                 BEGIN \
                     IF pg_catalog.current_setting('maktab.test_barrier_mac', true) = pg_catalog.encode(p_mac, 'hex') THEN \
                         PERFORM pg_catalog.pg_advisory_xact_lock(99887766); \
                     END IF; \
                     RETURN true; \
                 END; $$; \
                 GRANT EXECUTE ON FUNCTION public._test_sweep_barrier(bytea) TO maktab_drive_gc; \
                 CREATE POLICY _test_sweep_barrier_pol ON public.drive_published_objects \
                     AS RESTRICTIVE FOR SELECT TO maktab_drive_gc \
                     USING (public._test_sweep_barrier(storage_mac));",
            )
            .unwrap();

        let mut s1 = Client::connect(&runtime_dsn, NoTls).unwrap();
        {
            let mut tx = s1.transaction().unwrap();
            bind_scope(&mut tx);
            tx.execute(
                "INSERT INTO drive_published_objects \
                 (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                 VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
                &[&tenant_a.0, &ws_a.0, &race_mac_a_bytes, &race_key_a],
            )
            .unwrap();
            tx.commit().unwrap();
        }

        // First verify `FOR KEY SHARE` causes a non-blocked concurrent sweep to skip via SKIP LOCKED.
        let mut tx1 = s1.transaction().unwrap();
        bind_scope(&mut tx1);
        let pending_del: bool = tx1
            .query_one(
                "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects \
                 WHERE tenant_id = $1 AND workspace_id = $2 AND storage_mac = $3 \
                 FOR KEY SHARE",
                &[&tenant_a.0, &ws_a.0, &race_mac_a_bytes],
            )
            .unwrap()
            .get(0);
        assert!(!pending_del);
        {
            let mut s_skip = Client::connect(&purge_runtime_dsn, NoTls).unwrap();
            let mut tx_skip = s_skip.transaction().unwrap();
            bind_purge_scope(&mut tx_skip);
            let skipped: Vec<String> = tx_skip
                .query(
                    "SELECT storage_key FROM drive_sweep_orphaned_published_objects(now() - interval '905 seconds', 100)",
                    &[],
                )
                .unwrap()
                .into_iter()
                .map(|r| r.get(0))
                .collect();
            assert!(!skipped.contains(&race_key_a));
            tx_skip.commit().unwrap();
        }

        // Hold session advisory lock 99887766 on `super_conn` so Session 2's sweep takes its
        // Statement 1 snapshot BEFORE `tx1` commits, then pauses at the barrier.
        super_conn
            .execute("SELECT pg_catalog.pg_advisory_lock(99887766)", &[])
            .unwrap();

        // Session 1 inserts `drive_pending_finalizes` (still uncommitted!).
        let race_manifest = sha256_hex(b"pg-race-a-manifest");
        tx1.execute(
            "INSERT INTO drive_pending_finalizes \
             (decision_id, region, tenant_id, workspace_id, doc_id, subject_id, actor_id, \
              upload_id, target_version, manifest_sha256, blob_id, storage_mac, \
              published_key, total_bytes, expected_generation, expected_epoch, expires_at) \
             VALUES ($1, 'eu', $2, $3, $4, 'owner:pg-1', $5, 'up-race-a', 'ver-race-a', $6, \
                     $7, $8, $9, 1024, 1, 1, now() + interval '120 seconds')",
            &[
                &Uuid::from_u128(192).to_string(),
                &tenant_a.0,
                &ws_a.0,
                &doc_a.0,
                &owner_a.0,
                &race_manifest,
                &race_blob_a_bytes,
                &race_mac_a_bytes,
                &race_key_a,
            ],
        )
        .unwrap();

        let (pid_tx, pid_rx) = mpsc::channel::<i32>();
        let dsn_a = purge_runtime_dsn.clone();
        let barrier_hex = race_mac_a_hex.clone();
        let t_a = tenant_a.0;
        let w_a = ws_a.0;
        let sweep_handle = std::thread::spawn(move || -> Vec<String> {
            let mut s2 = Client::connect(&dsn_a, NoTls).unwrap();
            let pid: i32 = s2.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
            let mut tx2 = s2.transaction().unwrap();
            tx2.batch_execute(SET_DRIVE_PURGE_ROLE_SQL).unwrap();
            tx2.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = t_a.to_string();
            let w_s = w_a.to_string();
            tx2.query_one(
                "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                        pg_catalog.set_config('maktab.workspace_id', $2, true), \
                        pg_catalog.set_config('maktab.region', 'eu', true), \
                        pg_catalog.set_config('maktab.test_barrier_mac', $3, true)",
                &[&t_s, &w_s, &barrier_hex],
            )
            .unwrap();
            pid_tx.send(pid).unwrap();
            let rows = tx2
                .query(
                    "SELECT storage_key FROM drive_sweep_orphaned_published_objects(now() - interval '905 seconds', 100)",
                    &[],
                )
                .unwrap();
            let keys: Vec<String> = rows.into_iter().map(|r| r.get(0)).collect();
            tx2.commit().unwrap();
            keys
        });

        let sweep_pid = pid_rx.recv().unwrap();
        // Wait until Session 2 is blocked inside Statement 1's scan (snapshot ALREADY predates tx1 commit!).
        wait_for_blocked_lock(&db_url, sweep_pid);
        // Commit Session 1 (`drive_pending_finalizes` committed, `FOR KEY SHARE` released, row unchanged -> TM_Ok).
        tx1.commit().unwrap();
        // Release the advisory barrier so Session 2 resumes Statement 1 and proceeds to Statement 2!
        super_conn
            .execute("SELECT pg_catalog.pg_advisory_unlock(99887766)", &[])
            .unwrap();

        let swept_keys = sweep_handle.join().unwrap();
        assert!(!swept_keys.contains(&race_key_a));

        // Clean up test-only barrier policy and function immediately.
        super_conn
            .batch_execute(
                "DROP POLICY _test_sweep_barrier_pol ON public.drive_published_objects; \
                 DROP FUNCTION public._test_sweep_barrier(bytea);",
            )
            .unwrap();

        // Confirm `race_key_a` was NEVER stamped `pending_delete_at`.
        let mut tx_chk = s1.transaction().unwrap();
        bind_scope(&mut tx_chk);
        let is_pending: bool = tx_chk
            .query_one(
                "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects WHERE storage_key = $1",
                &[&race_key_a],
            )
            .unwrap()
            .get(0);
        assert!(!is_pending);
    }

    // Race B: Session 1 (Confirm DELETE) deletes a marked row inside an uncommitted tx while
    // Session 2 (Finalize) blocks on `FOR KEY SHARE`; once Session 1 commits, Session 2 sees 0
    // rows, re-inserts a fresh row with `pending_delete_at IS NULL`, and acquires `FOR KEY SHARE`.
    let race_mac_b = ws_keys.compute_storage_mac(b"pg-race-b-confirm-vs-finalize");
    let race_key_b = ws_keys.storage_object_key(&race_mac_b);
    let race_mac_b_bytes = race_mac_b.as_bytes().to_vec();
    {
        let mut s1 = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut s1_purge = Client::connect(&purge_runtime_dsn, NoTls).unwrap();
        {
            let mut tx = s1.transaction().unwrap();
            bind_scope(&mut tx);
            tx.execute(
                "INSERT INTO drive_published_objects \
                 (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                 VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
                &[
                    &tenant_a.0,
                    &ws_a.0,
                    &race_mac_b_bytes.as_slice(),
                    &race_key_b,
                ],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let race_b_stamp = {
            let mut tx = s1_purge.transaction().unwrap();
            bind_purge_scope(&mut tx);
            let marked: Vec<(String, i64)> = tx
                .query(
                    "SELECT storage_key, pending_delete_at_secs FROM drive_sweep_orphaned_published_objects(now() - interval '905 seconds', 100)",
                    &[],
                )
                .unwrap()
                .into_iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            let race_b_stamp = marked
                .iter()
                .find(|(k, _)| k == &race_key_b)
                .map(|(_, ts)| *ts)
                .expect("race_key_b must be marked");
            tx.commit().unwrap();
            race_b_stamp
        };

        // Orchestrate the exact P2 race window:
        // 1. Session 2 runs `INSERT ... ON CONFLICT DO NOTHING` (takes no lock on existing row).
        // 2. Session 1 deletes `race_key_b` via `drive_confirm_published_object_deleted` (uncommitted).
        // 3. Session 2 runs `SELECT ... FOR KEY SHARE` -> blocks on Session 1's DELETE lock.
        // 4. Session 1 commits -> Session 2 unblocks with 0 rows, retries (attempt 2), re-inserts
        //    a fresh row with `pending_delete_at IS NULL`, and acquires `FOR KEY SHARE`!
        let (inserted_tx, inserted_rx) = mpsc::channel::<i32>();
        let (deleted_tx, deleted_rx) = mpsc::channel();
        let dsn_b = runtime_dsn.clone();
        let mac_b = race_mac_b_bytes.clone();
        let key_b = race_key_b.clone();
        let t_b = tenant_a.0;
        let w_b = ws_a.0;
        let handle = std::thread::spawn(move || -> Result<usize, BlobDenyReason> {
            let mut s2 = Client::connect(&dsn_b, NoTls).unwrap();
            let pid: i32 = s2.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
            let mut tx2 = s2.transaction().unwrap();
            tx2.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
            tx2.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = t_b.to_string();
            let w_s = w_b.to_string();
            tx2.query_one(
                "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                        pg_catalog.set_config('maktab.workspace_id', $2, true), \
                        pg_catalog.set_config('maktab.region', 'eu', true)",
                &[&t_s, &w_s],
            )
            .unwrap();
            let mac_slice = mac_b.as_slice();
            for attempt in 1..=4 {
                tx2.execute(
                    "INSERT INTO drive_published_objects \
                     (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                     VALUES ($1, $2, $3, $4, now()) \
                     ON CONFLICT (tenant_id, workspace_id, storage_mac) DO NOTHING",
                    &[&t_b, &w_b, &mac_slice, &key_b],
                )
                .unwrap();
                if attempt == 1 {
                    inserted_tx.send(pid).unwrap();
                    deleted_rx.recv().unwrap();
                }
                if let Some(row) = tx2
                    .query_opt(
                        "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects \
                         WHERE tenant_id = $1 AND workspace_id = $2 AND storage_mac = $3 \
                         FOR KEY SHARE",
                        &[&t_b, &w_b, &mac_slice],
                    )
                    .unwrap()
                {
                    let pending_del: bool = row.get(0);
                    if pending_del {
                        return Err(BlobDenyReason::StorageUnavailable);
                    }
                    tx2.commit().unwrap();
                    return Ok(attempt);
                }
            }
            Err(BlobDenyReason::StorageUnavailable)
        });

        let pid_b = inserted_rx.recv().unwrap();
        let mut tx1 = s1_purge.transaction().unwrap();
        bind_purge_scope(&mut tx1);
        let stamp_f64 = race_b_stamp as f64;
        let deleted: bool = tx1
            .query_one(
                "SELECT drive_confirm_published_object_deleted($1, to_timestamp($2::double precision))",
                &[&race_key_b, &stamp_f64],
            )
            .unwrap()
            .get(0);
        assert!(deleted);
        deleted_tx.send(()).unwrap();

        wait_for_blocked_lock(&db_url, pid_b);
        // Commit Session 1's DELETE -> Session 2 unblocks with 0 rows, retries, and re-inserts!
        tx1.commit().unwrap();
        let attempts = handle.join().unwrap().unwrap();
        assert_eq!(attempts, 2);

        // Verify fresh row exists with `pending_delete_at IS NULL`.
        let mut tx_chk = s1.transaction().unwrap();
        bind_scope(&mut tx_chk);
        let is_pending: bool = tx_chk
            .query_one(
                "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects WHERE storage_key = $1",
                &[&race_key_b],
            )
            .unwrap()
            .get(0);
        assert!(!is_pending);
    }

    // Race C: Session 1 (Sweep) locks old row `FOR UPDATE` and marks `pending_delete_at = now()`
    // (uncommitted). Session 2 (Finalize) waits on `INSERT ... ON CONFLICT`'s speculative insert
    // against Session 1's uncommitted UPDATE; once Session 1 commits, Session 2's subsequent
    // `SELECT ... FOR KEY SHARE` sees `pending_delete_at IS NOT NULL` and fails closed
    // (`StorageUnavailable`). Also verify admin-only `drive_admin_clear_pending_delete` clears a
    // mark ONLY when a live reference exists.
    let race_mac_c = ws_keys.compute_storage_mac(b"pg-race-c-sweep-vs-finalize");
    let race_blob_c =
        ws_keys.compute_blob_id(BlobPurpose::Original, b"pg-race-c-sweep-vs-finalize");
    let race_key_c = ws_keys.storage_object_key(&race_mac_c);
    let race_mac_c_bytes = race_mac_c.as_bytes().to_vec();
    let race_blob_c_bytes = race_blob_c.as_bytes().to_vec();
    {
        let mut s1 = Client::connect(&runtime_dsn, NoTls).unwrap();
        let mut s1_purge = Client::connect(&purge_runtime_dsn, NoTls).unwrap();
        {
            let mut tx = s1.transaction().unwrap();
            bind_scope(&mut tx);
            tx.execute(
                "INSERT INTO drive_published_objects \
                 (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                 VALUES ($1, $2, $3, $4, now() - interval '1 hour')",
                &[
                    &tenant_a.0,
                    &ws_a.0,
                    &race_mac_c_bytes.as_slice(),
                    &race_key_c,
                ],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let mut tx1 = s1_purge.transaction().unwrap();
        bind_purge_scope(&mut tx1);
        let marked: Vec<String> = tx1
            .query(
                "SELECT storage_key FROM drive_sweep_orphaned_published_objects(now() - interval '905 seconds', 100)",
                &[],
            )
            .unwrap()
            .into_iter()
            .map(|r| r.get(0))
            .collect();
        assert!(marked.contains(&race_key_c));

        let (pid_tx, pid_rx) = mpsc::channel::<i32>();
        let dsn_c = runtime_dsn.clone();
        let mac_c = race_mac_c_bytes.clone();
        let key_c = race_key_c.clone();
        let t_c = tenant_a.0;
        let w_c = ws_a.0;
        let handle = std::thread::spawn(move || -> Result<(), BlobDenyReason> {
            let mut s2 = Client::connect(&dsn_c, NoTls).unwrap();
            let pid: i32 = s2.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
            let mut tx2 = s2.transaction().unwrap();
            tx2.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
            tx2.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = t_c.to_string();
            let w_s = w_c.to_string();
            tx2.query_one(
                "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                        pg_catalog.set_config('maktab.workspace_id', $2, true), \
                        pg_catalog.set_config('maktab.region', 'eu', true)",
                &[&t_s, &w_s],
            )
            .unwrap();
            pid_tx.send(pid).unwrap();
            let mac_slice = mac_c.as_slice();
            tx2.execute(
                "INSERT INTO drive_published_objects \
                 (tenant_id, workspace_id, storage_mac, storage_key, created_at) \
                 VALUES ($1, $2, $3, $4, now()) \
                 ON CONFLICT (tenant_id, workspace_id, storage_mac) DO NOTHING",
                &[&t_c, &w_c, &mac_slice, &key_c],
            )
            .unwrap();
            let pending_del: bool = tx2
                .query_one(
                    "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects \
                     WHERE tenant_id = $1 AND workspace_id = $2 AND storage_mac = $3 \
                     FOR KEY SHARE",
                    &[&t_c, &w_c, &mac_slice],
                )
                .unwrap()
                .get(0);
            if pending_del {
                return Err(BlobDenyReason::StorageUnavailable);
            }
            tx2.commit().unwrap();
            Ok(())
        });

        let pid_c = pid_rx.recv().unwrap();
        wait_for_blocked_lock(&db_url, pid_c);
        tx1.commit().unwrap();
        assert_eq!(
            handle.join().unwrap(),
            Err(BlobDenyReason::StorageUnavailable)
        );

        // Verify ALL `drive_admin_clear_pending_delete` guards on `race_key_c`:
        // 1. Immediately after marking (`pending_delete_at = now()`), clearing MUST fail while a
        //    GC ticket could still be live (`pending_delete_at > now() - interval '307 seconds'`).
        // 2. Once `pending_delete_at` ages past 307 s (test-only superuser time-travel), an
        //    UNREFERENCED row still returns `false`.
        // 3. Once a live reference (`drive_pending_finalizes`) is attached AND > 307 s has elapsed,
        //    `maktab_drive_admin` clears `pending_delete_at` back to NULL (`true`).
        {
            let mut adm = Client::connect(&admin_runtime_dsn, NoTls).unwrap();
            let mut tx_adm = adm.transaction().unwrap();
            tx_adm.batch_execute(SET_DRIVE_ADMIN_ROLE_SQL).unwrap();
            tx_adm.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = tenant_a.0.to_string();
            let w_s = ws_a.0.to_string();
            tx_adm
                .query_one(
                    "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                            pg_catalog.set_config('maktab.workspace_id', $2, true), \
                            pg_catalog.set_config('maktab.region', 'eu', true)",
                    &[&t_s, &w_s],
                )
                .unwrap();
            assert!(
                tx_adm
                    .query_one(
                        "SELECT drive_admin_clear_pending_delete($1, true)",
                        &[&race_key_c],
                    )
                    .is_err(),
                "must refuse clearing while a GC ticket could still be live (< 307 s)"
            );
        }
        {
            // Test-only superuser time-travel: age `pending_delete_at` past 307 s.
            let mut super_conn = Client::connect(&db_url, NoTls).unwrap();
            let mut tx_age = super_conn.transaction().unwrap();
            tx_age
                .batch_execute(
                    "ALTER TABLE public.drive_published_objects \
                     DISABLE TRIGGER drive_published_objects_protect_immutable_trg",
                )
                .unwrap();
            tx_age
                .execute(
                    "UPDATE public.drive_published_objects \
                        SET pending_delete_at = pg_catalog.now() - interval '400 seconds' \
                      WHERE storage_key = $1",
                    &[&race_key_c],
                )
                .unwrap();
            tx_age
                .batch_execute(
                    "ALTER TABLE public.drive_published_objects \
                     ENABLE TRIGGER drive_published_objects_protect_immutable_trg",
                )
                .unwrap();
            tx_age.commit().unwrap();
        }
        {
            // Still unreferenced after 400 s -> returns `false` (does NOT clear).
            let mut adm = Client::connect(&admin_runtime_dsn, NoTls).unwrap();
            let mut tx_adm = adm.transaction().unwrap();
            tx_adm.batch_execute(SET_DRIVE_ADMIN_ROLE_SQL).unwrap();
            tx_adm.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = tenant_a.0.to_string();
            let w_s = ws_a.0.to_string();
            tx_adm
                .query_one(
                    "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                            pg_catalog.set_config('maktab.workspace_id', $2, true), \
                            pg_catalog.set_config('maktab.region', 'eu', true)",
                    &[&t_s, &w_s],
                )
                .unwrap();
            let cleared_unref: bool = tx_adm
                .query_one(
                    "SELECT drive_admin_clear_pending_delete($1, true)",
                    &[&race_key_c],
                )
                .unwrap()
                .get(0);
            assert!(!cleared_unref);
            tx_adm.commit().unwrap();
        }
        // Now attach an active reference (`drive_pending_finalizes`) to `race_mac_c` and prove
        // `maktab_drive_admin` can recover it via `drive_admin_clear_pending_delete`.
        {
            let mut tx_ref = s1.transaction().unwrap();
            bind_scope(&mut tx_ref);
            let ref_manifest = sha256_hex(b"pg-race-c-recovery");
            tx_ref
                .execute(
                    "INSERT INTO drive_pending_finalizes \
                     (decision_id, region, tenant_id, workspace_id, doc_id, subject_id, actor_id, \
                      upload_id, target_version, manifest_sha256, blob_id, storage_mac, \
                      published_key, total_bytes, expected_generation, expected_epoch, expires_at) \
                     VALUES ($1, 'eu', $2, $3, $4, 'owner:pg-1', $5, 'up-race-c', 'ver-race-c', $6, \
                             $7, $8, $9, 1024, 1, 1, now() + interval '120 seconds')",
                    &[
                        &Uuid::from_u128(193).to_string(),
                        &tenant_a.0,
                        &ws_a.0,
                        &doc_a.0,
                        &owner_a.0,
                        &ref_manifest,
                        &race_blob_c_bytes.as_slice(),
                        &race_mac_c_bytes.as_slice(),
                        &race_key_c,
                    ],
                )
                .unwrap();
            tx_ref.commit().unwrap();
        }
        {
            let mut adm = Client::connect(&admin_runtime_dsn, NoTls).unwrap();
            let mut tx_adm = adm.transaction().unwrap();
            tx_adm.batch_execute(SET_DRIVE_ADMIN_ROLE_SQL).unwrap();
            tx_adm.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
            let t_s = tenant_a.0.to_string();
            let w_s = ws_a.0.to_string();
            tx_adm
                .query_one(
                    "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                            pg_catalog.set_config('maktab.workspace_id', $2, true), \
                            pg_catalog.set_config('maktab.region', 'eu', true)",
                    &[&t_s, &w_s],
                )
                .unwrap();
            let cleared: bool = tx_adm
                .query_one(
                    "SELECT drive_admin_clear_pending_delete($1, true)",
                    &[&race_key_c],
                )
                .unwrap()
                .get(0);
            assert!(cleared);
            let still_pending: bool = tx_adm
                .query_one(
                    "SELECT pending_delete_at IS NOT NULL FROM drive_published_objects WHERE storage_key = $1",
                    &[&race_key_c],
                )
                .unwrap()
                .get(0);
            assert!(!still_pending);
            tx_adm.commit().unwrap();
        }
    }

    // 3. Per-share revocation blocks share link while owner keeps access, and writes WORM ledger.
    authorizer
        .revoke_subject(&scope_a, doc_a, "share:pg-link-1", owner_a)
        .unwrap();
    assert_eq!(ledger.read_all().unwrap().len(), 1);
    assert!(issuer
        .issue(
            &AuthenticatedCaller {
                request_id: RequestId(Uuid::from_u128(2)),
                scope: scope_a,
                actor_id: share_actor,
                subject_id: String::from("share:pg-link-1"),
            },
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .is_err());
    // Owner still succeeds!
    assert!(issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .is_ok());

    // 4. Verify per-tenant audit chain, NOINHERIT zero-priv outside SET LOCAL ROLE, and triggers!
    let audit = pg_store.tenant_audit_log(tenant_a).unwrap();
    assert_eq!(audit.len(), 2);
    assert!(verify_audit_chain(&audit));

    let mut rt = Client::connect(&runtime_dsn, NoTls).unwrap();
    // 4a. Without `SET LOCAL ROLE maktab_drive_app`, NOINHERIT login holds ZERO table privileges!
    assert!(rt.query("SELECT 1 FROM drive_grant_epochs", &[]).is_err());

    // 4b. Under `maktab_drive_app`, direct DELETE on nonces is denied; prune-only function
    //     prunes genuinely expired nonces (`expires_at < now()`), AND clamps future `p_now`
    //     with `LEAST(p_now, now())` so live nonces/grants/finalizes can NEVER be wiped!
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        assert!(tx.execute("DELETE FROM drive_blob_nonces", &[]).is_err());
    }
    assert!(authorizer.prune_expired_nonces() >= 4);

    // Issue and authorize one LIVE grant at wall-clock `now()` (`expires_at = now() + 30s`),
    // then invoke `drive_prune_expired_nonces(now() + interval '1 hour')` and verify the live
    // nonce is NOT deleted and replay is STILL rejected!
    clock.set(UnixTime(now_unix_secs()));
    let live_grant = issuer
        .issue(
            &owner_caller,
            &IssueGrantRequest {
                doc_id: doc_a,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let live_proof = proof_for(BlobMethod::Get, &live_grant.grant_token, "pg-live-nonce");
    assert!(
        authorizer
            .handle_authorize(
                &head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(104).to_string(),
                    region: BlobRegion::Eu,
                    grant_token: live_grant.grant_token.clone(),
                    proof_token: live_proof.clone(),
                    http_method: String::from("GET"),
                    range: Some(range),
                    content_length: None,
                    content_sha256: None,
                    staged_parts: None,
                },
            )
            .allowed
    );
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let wiped: i64 = tx
            .query_one(
                "SELECT drive_prune_expired_nonces(now() + interval '1 hour')",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(
            wiped, 0,
            "future p_now must be clamped to now() and wipe zero live nonces"
        );
    }
    let replay_after_future_prune = authorizer.handle_authorize(
        &head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(105).to_string(),
            region: BlobRegion::Eu,
            grant_token: live_grant.grant_token,
            proof_token: live_proof,
            http_method: String::from("GET"),
            range: Some(range),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(!replay_after_future_prune.allowed);
    assert_eq!(
        replay_after_future_prune.reason,
        BlobDenyReason::ReplayedNonce
    );

    // 4c. Monotonic trigger forbids lowering drive_grant_epochs.epoch!
    let bumped = authorizer
        .reconcile_after_restore(&ledger.read_all().unwrap(), owner_a)
        .unwrap();
    assert!(bumped >= 2);
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        assert!(tx
            .execute(
                "UPDATE drive_grant_epochs SET epoch = 1 WHERE region = 'eu'",
                &[]
            )
            .is_err());
    }

    // 4d. Audit immutability & fork/hash triggers reject UPDATE, DELETE, fork, and bad hash!
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let tenant_str = tenant_a.0.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&tenant_str],
        )
        .unwrap();
        assert!(tx
            .execute("UPDATE drive_audit_events SET event_code = 'tampered'", &[])
            .is_err());
    }
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let tenant_str = tenant_a.0.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&tenant_str],
        )
        .unwrap();
        assert!(tx.execute("DELETE FROM drive_audit_events", &[]).is_err());
    }
    {
        let mut tx = rt.transaction().unwrap();
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).unwrap();
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).unwrap();
        let tenant_str = tenant_a.0.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&tenant_str],
        )
        .unwrap();
        let fake_hash = sha256_hex(b"forged");
        assert!(tx
            .execute(
                "INSERT INTO drive_audit_events \
                 (tenant_id, seq, occurred_at, region, workspace_id, doc_id, actor_id, \
                  event_code, generation, epoch, prev_hash, entry_hash) \
                 VALUES ($1, 99, 1900000000, 'eu', $2, $3, $4, 'forged', 1, 1, $5, $6)",
                &[
                    &tenant_a.0,
                    &ws_a.0,
                    &doc_a.0,
                    &owner_a.0,
                    &GENESIS_AUDIT_HASH,
                    &fake_hash,
                ],
            )
            .is_err());
    }

    // Pool-return reset (`DISCARD ALL`) works cleanly.
    pg_store.reset_connection().unwrap();
    drop(rt);
    drop(issuer);
    drop(authorizer);
    drop(pg_store);
    if let Ok(mut admin) = Client::connect(&base_url, NoTls) {
        let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"));
    }
}
