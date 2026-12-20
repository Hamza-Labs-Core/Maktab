//! Real PostgreSQL 16 integration tests for [`PgDriveStore`] (`S03-01` + `S06-01`).
//!
//! Runs against the shared CI PostgreSQL 16 instance specified by `DATABASE_URL` (`maktab_ci`
//! superuser for test DB creation & `apply_all_migrations`). When `MAKTAB_REQUIRE_POSTGRES=1`
//! (set in Linux CI `test-linux`), missing `DATABASE_URL` fails the test.
//!
//! Runtime posture verified:
//! - Applies all migrations strictly via `maktab_server::drive::pg::apply_all_migrations`
//!   (in `MIGRATIONS` order: `0401 -> 0402 -> 0601 -> 0301 -> 0802`).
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
    compute_parts_manifest_sha256, grant_token_hash, sha256_hex, Es256KeyPair,
};
use maktab_crypto::{base64url_encode, OsRandom, SecretBytes, SecureRandom};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::BlobPurpose;
use maktab_protocol::drive_gateway::{
    pending_finalize_ttl_secs, AuthorizeBlobRequest, BlobDenyReason, BlobMethod, BlobProofClaims,
    BlobRegion, BlobRepresentation, ByteInterval, CommitBlobRequest, RolloutMode, StagedPartRef,
    CHANNEL_AUTH_HEADER, INTERNAL_AUTHORIZE_PATH, INTERNAL_COMMIT_PATH,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, RequestId, TenantId, WorkspaceId,
};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::db::{RolePostureError, PIN_DRIVE_SEARCH_PATH_SQL, SET_DRIVE_APP_ROLE_SQL};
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
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after unix epoch")
        .as_secs()
}

const GATEWAY_LOGIN: &str = "maktab_test_gateway_login";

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
        "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id) \
         VALUES ($1, $2, $3, NULL, 'folder', 'Root', $4)",
        &[&tenant_id.0, &workspace_id.0, &root_id, &owner_id.0],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
         VALUES ($1, $2, $3, $3, 0)",
        &[&tenant_id.0, &workspace_id.0, &root_id],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id) \
         VALUES ($1, $2, $3, $4, 'file', 'contract.mks1', $5)",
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

        // Provision NOINHERIT single-role runtime login (`WITH INHERIT FALSE, SET TRUE`).
        migrator
            .batch_execute(&format!(
                "DO $$ BEGIN \
                    BEGIN CREATE ROLE {GATEWAY_LOGIN} LOGIN NOINHERIT PASSWORD '{pass}' \
                          NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION; \
                    EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END; \
                 END $$; \
                 ALTER ROLE {GATEWAY_LOGIN} NOINHERIT PASSWORD '{pass}' \
                       NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION; \
                 GRANT maktab_drive_app TO {GATEWAY_LOGIN} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {GATEWAY_LOGIN};"
            ))
            .unwrap();

        seed_drive_item(&mut migrator, tenant_a, ws_a, doc_a, owner_a);
    }

    let regional_root = SecretBytes::random(&OsRandom, 32).unwrap();
    let ledger = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu));

    // 0. Posture guard: superuser login MUST be refused by `RolePosture::verify(DRIVE_APP_SERVICE_ROLE)`.
    assert!(matches!(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &db_url,
            regional_root.clone(),
            ledger.clone()
        ),
        Err(PgGatewayConnectError::Posture(RolePostureError::Privileged))
    ));

    // Connect as the verified NOINHERIT single-role runtime login!
    let pg_store = Arc::new(
        PgDriveStore::connect(
            BlobRegion::Eu,
            &runtime_dsn,
            regional_root.clone(),
            ledger.clone(),
        )
        .unwrap(),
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

    // Anchor clock 120 s before wall-clock `now()` so early grants/nonces expire naturally in
    // PostgreSQL wall-clock time while fresh grants at `now()` remain live.
    let base_wall = now_unix_secs();
    let clock = Arc::new(ManualClock::new(UnixTime(base_wall.saturating_sub(120))));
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
        keys,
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
    // uncommitted `pg-up-orphan-pub`) expire! And the orphaned published key is swept while
    // the live committed `published_key` is preserved.
    clock.advance(16 * 60);
    let expired = pg_store
        .expire_abandoned_parts_for_scope(&scope_a, clock.now())
        .unwrap();
    assert_eq!(expired.len(), 2);
    let swept = authorizer
        .sweep_orphaned_published_objects(&scope_a, 0, 100)
        .unwrap();
    assert_eq!(swept, vec![orphan_pub_key]);
    assert!(authorizer
        .sweep_orphaned_published_objects(&scope_a, 0, 100)
        .unwrap()
        .is_empty());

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
