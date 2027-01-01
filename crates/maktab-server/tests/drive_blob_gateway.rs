//! Integration tests for S03-01 server-side EU/US blob grant issuance, primary-locked
//! authorization, two-phase finalize commit, per-share revocation, external WORM ledger DR,
//! per-tenant audit chains, nonce pruning, and forced RLS.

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
    GcSweepRequest, GcTicketClaims, RolloutMode, StagedPartRef, CHANNEL_AUTH_HEADER,
    GC_TICKET_TTL_SECS, INTERNAL_AUTHORIZE_PATH, INTERNAL_COMMIT_PATH, INTERNAL_GC_CONFIRM_PATH,
    INTERNAL_GC_SWEEP_PATH, MAX_BLOB_CHUNK_BYTES, MAX_GRANT_CLOCK_SKEW_SECS, MAX_STAGED_PARTS,
    ORPHAN_SWEEP_MIN_GRACE_SECS,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, MaktabErrorCode, RequestId, TenantId,
    WorkspaceId,
};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest,
};
use maktab_server::drive::gateway::{
    verify_audit_chain, AccessGrantRow, BlobDocumentRow, DriveStore, GrantKeyRing,
    InMemoryDriveStore, ObjectLockedLedgerSink, RevocationLedgerSink, RlsScope,
};
use maktab_server::http::{Method, RequestHead};
use maktab_server::{DRIVE_BLOB_GRANTS_MIGRATION_SQL, MIGRATIONS};
use std::sync::{Arc, Barrier, RwLock};
use uuid::Uuid;

struct DriveHarness {
    region: BlobRegion,
    clock: Arc<ManualClock>,
    keys: Arc<RwLock<GrantKeyRing>>,
    ledger: Arc<ObjectLockedLedgerSink>,
    store: Arc<InMemoryDriveStore>,
    issuer: BlobGrantIssuer,
    authorizer: BlobAuthorizer,
    channel_secret: String,
    client_key: Es256KeyPair,
    scope: RlsScope,
    doc_id: DocumentId,
    doc_b_id: DocumentId,
    owner: ActorId,
    owner_subject: String,
    share_editor: ActorId,
    share_editor_subject: String,
    viewer: ActorId,
    viewer_subject: String,
}

impl DriveHarness {
    fn new(region: BlobRegion, total_bytes: u64) -> Self {
        let clock = Arc::new(ManualClock::new(UnixTime(1_900_000_000)));
        let signing = Es256KeyPair::generate(&OsRandom, format!("{}-k1", region.as_str())).unwrap();
        let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
        let regional_root = SecretBytes::random(&OsRandom, 32).unwrap();
        let ledger = Arc::new(ObjectLockedLedgerSink::new(region));
        let store = Arc::new(InMemoryDriveStore::with_regional_root(
            region,
            regional_root.clone(),
            ledger.clone(),
        ));
        store.set_rollout(RolloutMode::Enabled, true);
        let channel_raw = base64url_encode(&OsRandom.generate(32).unwrap());
        let channel_secret = SecretBytes::from_slice(channel_raw.as_bytes());
        let issuer = BlobGrantIssuer::new(
            region.home_region(),
            keys.clone(),
            store.clone(),
            clock.clone(),
            Arc::new(OsRandom),
        )
        .unwrap();
        let authorizer = BlobAuthorizer::new(
            region.home_region(),
            channel_secret,
            keys.clone(),
            store.clone(),
            clock.clone(),
        )
        .unwrap();
        let client_key = Es256KeyPair::generate(&OsRandom, "client-1").unwrap();
        let tenant_id = TenantId(Uuid::from_u128(0x1001));
        let workspace_id = WorkspaceId(Uuid::from_u128(0x2001));
        let doc_id = DocumentId(Uuid::from_u128(0x3001));
        let doc_b_id = DocumentId(Uuid::from_u128(0x3002));
        let owner = ActorId(Uuid::from_u128(0x4001));
        let share_editor = ActorId(Uuid::from_u128(0x4003));
        let viewer = ActorId(Uuid::from_u128(0x4002));
        let owner_subject = String::from("owner:actor-4001");
        let share_editor_subject = String::from("share:link-editor-1");
        let viewer_subject = String::from("share:link-viewer-1");

        let ws_keys = WorkspaceBlobKeys::derive_from_regional_root(
            region.home_region(),
            tenant_id,
            workspace_id,
            &regional_root,
        )
        .unwrap();
        let blob_id = ws_keys.compute_blob_id(BlobPurpose::Original, b"synthetic-plaintext");
        let storage_mac = ws_keys.compute_storage_mac(b"synthetic-mks1-ciphertext");
        let tile_blob_id = ws_keys.compute_blob_id(BlobPurpose::Projection, b"watermarked-tile");
        let tile_storage_mac = ws_keys.compute_storage_mac(b"watermarked-tile");
        for id in [doc_id, doc_b_id] {
            store.upsert_document(BlobDocumentRow {
                tenant_id,
                workspace_id,
                doc_id: id,
                object_version: String::from("ver-0001"),
                home_region: region.home_region(),
                blob_id,
                storage_mac,
                total_bytes,
                watermarked_tile_blob_id: Some(tile_blob_id),
                watermarked_tile_storage_mac: Some(tile_storage_mac),
                watermarked_tile_bytes: Some(4096),
            });
            store.upsert_access_grant(AccessGrantRow {
                tenant_id,
                workspace_id,
                doc_id: id,
                subject_id: owner_subject.clone(),
                actor_id: owner,
                role: DocumentRole::Owner,
                view_only: false,
                generation: 1,
                revoked: false,
                share_expires_at: None,
            });
            store.upsert_access_grant(AccessGrantRow {
                tenant_id,
                workspace_id,
                doc_id: id,
                subject_id: share_editor_subject.clone(),
                actor_id: share_editor,
                role: DocumentRole::Editor,
                view_only: false,
                generation: 1,
                revoked: false,
                share_expires_at: None,
            });
            store.upsert_access_grant(AccessGrantRow {
                tenant_id,
                workspace_id,
                doc_id: id,
                subject_id: viewer_subject.clone(),
                actor_id: viewer,
                role: DocumentRole::Viewer,
                view_only: true,
                generation: 1,
                revoked: false,
                share_expires_at: None,
            });
        }

        Self {
            region,
            clock,
            keys,
            ledger,
            store,
            issuer,
            authorizer,
            channel_secret: channel_raw,
            client_key,
            scope: RlsScope {
                tenant_id,
                workspace_id,
                region: region.home_region(),
            },
            doc_id,
            doc_b_id,
            owner,
            owner_subject,
            share_editor,
            share_editor_subject,
            viewer,
            viewer_subject,
        }
    }

    fn caller(&self, actor_id: ActorId, subject_id: &str) -> AuthenticatedCaller {
        AuthenticatedCaller {
            request_id: RequestId(Uuid::from_u128(0x9001)),
            scope: self.scope,
            actor_id,
            subject_id: subject_id.to_owned(),
        }
    }

    fn auth_head(&self, path: &str) -> RequestHead {
        RequestHead::new(Method::Post, path)
            .with_header("host", self.region.home_region().hostname())
            .with_header(CHANNEL_AUTH_HEADER, &self.channel_secret)
    }

    fn proof_for(&self, method: BlobMethod, grant_token: &str, jti: &str) -> String {
        self.client_key
            .sign_blob_proof(&BlobProofClaims {
                jti: String::from(jti),
                htm: String::from(method.http_method()),
                htu: self.region.blob_url(method),
                iat: self.clock.now(),
                grant_hash: grant_token_hash(grant_token),
            })
            .unwrap()
    }
}

#[test]
fn ksa_and_ae_cannot_construct_r2_grant_issuer_or_authorizer() {
    let clock = Arc::new(ManualClock::new(UnixTime(1_900_000_000)));
    let signing = Es256KeyPair::generate(&OsRandom, "k1").unwrap();
    let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
    let store = Arc::new(InMemoryDriveStore::enabled(BlobRegion::Eu));
    let secret = SecretBytes::random(&OsRandom, 32).unwrap();

    for forbidden in [HomeRegion::MeKsa, HomeRegion::Ae] {
        assert_eq!(
            BlobGrantIssuer::new(
                forbidden,
                keys.clone(),
                store.clone(),
                clock.clone(),
                Arc::new(OsRandom),
            )
            .err(),
            Some(MaktabErrorCode::ResidencyViolation)
        );
        assert_eq!(
            BlobAuthorizer::new(
                forbidden,
                secret.clone(),
                keys.clone(),
                store.clone(),
                clock.clone(),
            )
            .err(),
            Some(MaktabErrorCode::ResidencyViolation)
        );
    }

    // Verify hardened SQL migration invariants & explicit MIGRATIONS order (`0601` before `0301`).
    let ids: Vec<&str> = MIGRATIONS.iter().map(|m| m.id).collect();
    assert_eq!(
        ids,
        vec![
            "0401_identity",
            "0402_devices",
            "0501_collab_genesis",
            "0601_drive",
            "0602_acl",
            "0603_share_hardening",
            "0301_drive_blob_grants",
            "0802_sign_report",
            "0604_share_audit_regions",
            "0605_storage",
            "0606_quarantine_audit",
            "0607_restore_reconcile_fence",
            "0608_tile_cleanup",
            "0609_identity_restore",
            "0610_identity_restore_fence",
            "0611_search_templates",
            "0612_comments_mentions",
            "0803_collab_log",
            "0804_sharing_limits",
            "0803_sign",
            "0804_fields",
            "0613_pdf_exports",
            "0613_history",
            "0614_history_audit",
            "0805_provider",
            "0806_automation",
            "0807_integrations",
            "0901_history_guard",
            "0902_agent_grants",
            "0903_regional_live",
            "0904_live_history",
            "0905_member_tenure",
            "0906_regional_auth_bindings",
            "0907_regional_binding_restore",
            "0908_identity_restore_scope",
            "0909_regional_removal_lock",
            "0910_regional_membership",
            "0911_regional_org_revocation",
            "0912_workspace_member_tenure",
            "0913_signout_receipts",
            "0914_regional_drive_history",
        ]
    );
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("FORCE ROW LEVEL SECURITY"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("maktab_drive_app"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("REFERENCES drive_items"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("storage_mac"));
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("content_sha256"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("CHECK (home_region IN ('eu', 'us'))"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("LEAST(p_now, pg_catalog.now())"));
    assert!(
        DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("SET search_path = pg_catalog, public, pg_temp")
    );
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("SET search_path = pg_catalog, public\n"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_enforce_monotonic_epoch"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("UNIQUE (tenant_id, prev_hash)"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_audit_immutable"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_published_objects"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("pending_delete_at"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("maktab_drive_gc"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL
        .contains("GRANT EXECUTE ON FUNCTION drive_scope(uuid, uuid) TO maktab_drive_gc"));
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_published_objects_preauth_sel"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("pg_catalog.pg_auth_members"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL
        .contains("GREATEST(o.created_at, COALESCE(o.pending_delete_at"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("TO maktab_drive_purge"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("interval '307 seconds'"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("BEFORE INSERT OR UPDATE"));
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("maktab.gc_stamp"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_list_gc_candidate_scopes"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_sweep_orphaned_published_objects"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_confirm_published_object_deleted"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_admin_clear_pending_delete"));
    assert!(DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("drive_prune_expired_nonces"));
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL
        .contains("GRANT SELECT, INSERT, DELETE ON drive_blob_nonces"));
    assert!(!DRIVE_BLOB_GRANTS_MIGRATION_SQL.contains("CREATE TABLE drive_revocation_ledger"));
}

#[test]
fn forced_rls_viewer_isolation_nonce_pruning_and_fake_clock_grant_rejection() {
    let h = DriveHarness::new(BlobRegion::Eu, 8 * MAX_BLOB_CHUNK_BYTES);
    let range = ByteInterval::new(0, MAX_BLOB_CHUNK_BYTES - 1).unwrap();

    // Cross-tenant RLS scope is denied.
    let foreign_caller = AuthenticatedCaller {
        request_id: RequestId(Uuid::from_u128(0x9002)),
        scope: RlsScope {
            tenant_id: TenantId(Uuid::from_u128(0xdead)),
            workspace_id: h.scope.workspace_id,
            region: HomeRegion::Eu,
        },
        actor_id: h.owner,
        subject_id: h.owner_subject.clone(),
    };
    assert_eq!(
        h.issuer
            .issue(
                &foreign_caller,
                &IssueGrantRequest {
                    doc_id: h.doc_id,
                    method: BlobMethod::Get,
                    representation: BlobRepresentation::CiphertextChunk,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: None,
                    upload_id: None,
                    target_version: None,
                },
            )
            .unwrap_err(),
        BlobDenyReason::AccessDenied
    );

    // Viewer cannot obtain CiphertextChunk, only WatermarkedTile.
    assert_eq!(
        h.issuer
            .issue(
                &h.caller(h.viewer, &h.viewer_subject),
                &IssueGrantRequest {
                    doc_id: h.doc_id,
                    method: BlobMethod::Get,
                    representation: BlobRepresentation::CiphertextChunk,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: None,
                    upload_id: None,
                    target_version: None,
                },
            )
            .unwrap_err(),
        BlobDenyReason::ViewerSourceForbidden
    );
    let tile_range = ByteInterval::new(0, 4095).unwrap();
    let tile_grant = h
        .issuer
        .issue(
            &h.caller(h.viewer, &h.viewer_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::WatermarkedTile,
                range: tile_range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let tile_proof = h.proof_for(BlobMethod::Get, &tile_grant.grant_token, "p-tile-1");
    let tile_resp = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(1).to_string(),
            region: BlobRegion::Eu,
            grant_token: tile_grant.grant_token.clone(),
            proof_token: tile_proof.clone(),
            http_method: String::from("GET"),
            range: Some(tile_range),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(tile_resp.allowed);
    assert!(tile_resp
        .storage_key
        .as_deref()
        .unwrap()
        .starts_with(&format!("workspaces/{}/blobs/", h.scope.workspace_id.0)));

    // Replay of the exact same proof/grant is rejected before expiry; pruning before expiry removes 0.
    assert_eq!(h.authorizer.prune_expired_nonces(), 0);
    let replay = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(2).to_string(),
            region: BlobRegion::Eu,
            grant_token: tile_grant.grant_token,
            proof_token: tile_proof,
            http_method: String::from("GET"),
            range: Some(tile_range),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(!replay.allowed);
    assert_eq!(replay.reason, BlobDenyReason::ReplayedNonce);

    // After grant TTL passes, pruning cleans expired nonces cleanly.
    h.clock.advance(31);
    assert_eq!(h.authorizer.prune_expired_nonces(), 2);
}

#[test]
fn per_share_revocation_blocks_only_revoked_link_while_owner_retains_access() {
    let h = Arc::new(DriveHarness::new(BlobRegion::Eu, 8 * MAX_BLOB_CHUNK_BYTES));
    let range0 = ByteInterval::new(0, MAX_BLOB_CHUNK_BYTES - 1).unwrap();
    let range1 = ByteInterval::new(MAX_BLOB_CHUNK_BYTES, 2 * MAX_BLOB_CHUNK_BYTES - 1).unwrap();

    // Share recipient obtains two grants BEFORE share revocation.
    let g0 = h
        .issuer
        .issue(
            &h.caller(h.share_editor, &h.share_editor_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range: range0,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let g1 = h
        .issuer
        .issue(
            &h.caller(h.share_editor, &h.share_editor_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Head,
                representation: BlobRepresentation::CiphertextChunk,
                range: range1,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();

    // Audit outage OR WORM ledger outage blocks revocation (fail closed).
    h.store.set_audit_write_failing(true);
    assert_eq!(
        h.authorizer
            .revoke_subject(&h.scope, h.doc_id, &h.share_editor_subject, h.owner)
            .unwrap_err(),
        BlobDenyReason::AuthorityUnavailable
    );
    h.store.set_audit_write_failing(false);

    h.ledger.set_failing(true);
    assert_eq!(
        h.authorizer
            .revoke_subject(&h.scope, h.doc_id, &h.share_editor_subject, h.owner)
            .unwrap_err(),
        BlobDenyReason::AuthorityUnavailable
    );
    h.ledger.set_failing(false);

    // Chunk 0 authorized before revocation; thread barrier synchronizes revocation commit.
    let p0 = h.proof_for(BlobMethod::Get, &g0.grant_token, "p-chunk-0");
    assert!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(10).to_string(),
                    region: BlobRegion::Eu,
                    grant_token: g0.grant_token,
                    proof_token: p0,
                    http_method: String::from("GET"),
                    range: Some(range0),
                    content_length: None,
                    content_sha256: None,
                    staged_parts: None,
                },
            )
            .allowed
    );

    let barrier = Arc::new(Barrier::new(2));
    let h_revoker = h.clone();
    let b_revoker = barrier.clone();
    let revoker = std::thread::spawn(move || {
        let next_gen = h_revoker
            .authorizer
            .revoke_subject(
                &h_revoker.scope,
                h_revoker.doc_id,
                &h_revoker.share_editor_subject,
                h_revoker.owner,
            )
            .unwrap();
        assert_eq!(next_gen, 2);
        b_revoker.wait();
    });
    barrier.wait();
    revoker.join().unwrap();

    // Share link's subsequent HEAD fails immediately with Revoked.
    let p1 = h.proof_for(BlobMethod::Head, &g1.grant_token, "p-chunk-1");
    let blocked = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(11).to_string(),
            region: BlobRegion::Eu,
            grant_token: g1.grant_token,
            proof_token: p1,
            http_method: String::from("HEAD"),
            range: Some(range1),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(!blocked.allowed);
    assert_eq!(blocked.reason, BlobDenyReason::Revoked);

    // Document OWNER still retains full access after the share link was revoked!
    let owner_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range: range0,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let owner_proof = h.proof_for(
        BlobMethod::Get,
        &owner_grant.grant_token,
        "p-owner-still-ok",
    );
    let owner_resp = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(12).to_string(),
            region: BlobRegion::Eu,
            grant_token: owner_grant.grant_token,
            proof_token: owner_proof,
            http_method: String::from("GET"),
            range: Some(range0),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(owner_resp.allowed);
    assert!(verify_audit_chain(
        &h.store.tenant_audit_log(h.scope.tenant_id)
    ));
}

#[test]
fn two_phase_finalize_server_digest_chain_part_ownership_committed_gc_and_worm_dr() {
    let h = DriveHarness::new(BlobRegion::Us, MAX_BLOB_CHUNK_BYTES);
    let range = ByteInterval::new(0, 1023).unwrap();
    let snapshot_before_revoke = h.store.snapshot_db();

    // 1. Key rotation & withdrawal invalidates old-key grants.
    let pre_rot = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    let rotated_key = Es256KeyPair::generate(&OsRandom, "us-k2").unwrap();
    h.keys.write().unwrap().rotate(rotated_key, false);
    let p_old = h.proof_for(BlobMethod::Get, &pre_rot.grant_token, "p-old");
    assert_eq!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(20).to_string(),
                    region: BlobRegion::Us,
                    grant_token: pre_rot.grant_token,
                    proof_token: p_old,
                    http_method: String::from("GET"),
                    range: Some(range),
                    content_length: None,
                    content_sha256: None,
                    staged_parts: None,
                },
            )
            .reason,
        BlobDenyReason::InvalidGrant
    );

    // 2. Stage part 0 for doc_id (`ver-0002`) AND one separate abandoned part (`up-abandoned`).
    let part_sha = sha256_hex(b"part-0-bytes");
    let put_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(part_sha.clone()),
                upload_id: Some(String::from("up-1")),
                target_version: Some(String::from("ver-0002")),
            },
        )
        .unwrap();
    let put_proof = h.proof_for(BlobMethod::PutPart, &put_grant.grant_token, "p-put-0");
    assert!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(21).to_string(),
                    region: BlobRegion::Us,
                    grant_token: put_grant.grant_token,
                    proof_token: put_proof,
                    http_method: String::from("PUT"),
                    range: Some(range),
                    content_length: Some(1024),
                    content_sha256: Some(part_sha.clone()),
                    staged_parts: None,
                },
            )
            .allowed
    );

    // Stage an abandoned part that will never be finalized.
    let _abandoned = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(part_sha.clone()),
                upload_id: Some(String::from("up-abandoned")),
                target_version: Some(String::from("ver-abandoned")),
            },
        )
        .unwrap();

    let parts = vec![StagedPartRef {
        part_index: 0,
        range,
        sha256: part_sha.clone(),
    }];
    let server_manifest_sha = compute_parts_manifest_sha256(&parts);

    // 2a. Passing raw part-0 digest instead of server-computed manifest digest MUST fail!
    let bad_digest_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(part_sha),
                upload_id: Some(String::from("up-1")),
                target_version: Some(String::from("ver-0002")),
            },
        )
        .unwrap();
    let bad_digest_proof = h.proof_for(
        BlobMethod::FinalizeUpload,
        &bad_digest_grant.grant_token,
        "p-bad-digest",
    );
    assert_eq!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(210).to_string(),
                    region: BlobRegion::Us,
                    grant_token: bad_digest_grant.grant_token,
                    proof_token: bad_digest_proof,
                    http_method: String::from("POST"),
                    range: None,
                    content_length: None,
                    content_sha256: None,
                    staged_parts: Some(parts.clone()),
                },
            )
            .reason,
        BlobDenyReason::DigestMismatch
    );

    // 2b. Cross-document publish (attempting to publish `up-1` parts onto `doc_b_id`) MUST fail!
    let cross_doc_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_b_id,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(server_manifest_sha.clone()),
                upload_id: Some(String::from("up-1")),
                target_version: Some(String::from("ver-0002")),
            },
        )
        .unwrap();
    let cross_doc_proof = h.proof_for(
        BlobMethod::FinalizeUpload,
        &cross_doc_grant.grant_token,
        "p-cross-doc",
    );
    assert_eq!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(211).to_string(),
                    region: BlobRegion::Us,
                    grant_token: cross_doc_grant.grant_token,
                    proof_token: cross_doc_proof,
                    http_method: String::from("POST"),
                    range: None,
                    content_length: None,
                    content_sha256: None,
                    staged_parts: Some(parts.clone()),
                },
            )
            .reason,
        BlobDenyReason::VersionMismatch
    );

    // 2c. Valid Phase-1 prepare succeeds WITHOUT moving the live document version yet!
    let fin_decision = Uuid::from_u128(22).to_string();
    let fin_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(server_manifest_sha.clone()),
                upload_id: Some(String::from("up-1")),
                target_version: Some(String::from("ver-0002")),
            },
        )
        .unwrap();
    let fin_proof = h.proof_for(BlobMethod::FinalizeUpload, &fin_grant.grant_token, "p-fin");
    let prep = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: fin_decision.clone(),
            region: BlobRegion::Us,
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
        Some(h.clock.now().plus(pending_finalize_ttl_secs(1)))
    );
    let published_key = prep.storage_key.clone().unwrap();
    // Live version MUST STILL be `ver-0001` before Phase-2 commit!
    let (doc_before_commit, _) = h
        .store
        .read_document_and_grant_rls(&h.scope, h.doc_id, &h.owner_subject)
        .unwrap()
        .unwrap();
    assert_eq!(doc_before_commit.object_version, "ver-0001");

    // 2d. Phase-2 commit flips live pointer and marks staged parts committed!
    let commit = h.authorizer.handle_commit(
        &h.auth_head(INTERNAL_COMMIT_PATH),
        &CommitBlobRequest {
            decision_id: fin_decision,
            region: BlobRegion::Us,
            storage_key: published_key.clone(),
            total_bytes: 1024,
            manifest_sha256: server_manifest_sha,
        },
    );
    assert!(commit.committed);
    assert_eq!(commit.object_version.as_deref(), Some("ver-0002"));
    let (doc_after_commit, _) = h
        .store
        .read_document_and_grant_rls(&h.scope, h.doc_id, &h.owner_subject)
        .unwrap()
        .unwrap();
    assert_eq!(doc_after_commit.object_version, "ver-0002");

    // Committed parts MUST NOT expire; ONLY the 1 abandoned uncommitted part expires!
    // Also prepare one orphaned finalize whose Phase-2 commit never arrives, and confirm the
    // GC sweep deletes ONLY the unreferenced orphan key while preserving live `published_key`.
    let orphan_sha = sha256_hex(b"orphan-published-object");
    let orphan_put_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::PutPart,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(orphan_sha.clone()),
                upload_id: Some(String::from("up-orphan-pub")),
                target_version: Some(String::from("ver-orphan-pub")),
            },
        )
        .unwrap();
    let orphan_put_proof = h.proof_for(
        BlobMethod::PutPart,
        &orphan_put_grant.grant_token,
        "p-orphan-put",
    );
    assert!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(25).to_string(),
                    region: BlobRegion::Us,
                    grant_token: orphan_put_grant.grant_token,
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
    let orphan_fin_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(orphan_manifest),
                upload_id: Some(String::from("up-orphan-pub")),
                target_version: Some(String::from("ver-orphan-pub")),
            },
        )
        .unwrap();
    let orphan_fin_proof = h.proof_for(
        BlobMethod::FinalizeUpload,
        &orphan_fin_grant.grant_token,
        "p-orphan-fin",
    );
    let orphan_prep = h.authorizer.handle_authorize(
        &h.auth_head(INTERNAL_AUTHORIZE_PATH),
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(26).to_string(),
            region: BlobRegion::Us,
            grant_token: orphan_fin_grant.grant_token,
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
    // While pending finalize is still unexpired (and within ORPHAN_SWEEP_MIN_GRACE_SECS = 905 s),
    // GC MUST NOT sweep the orphan key even when caller passes grace_secs = 0.
    assert!(h
        .authorizer
        .sweep_orphaned_published_objects(&h.scope, 0, 100)
        .unwrap()
        .is_empty());

    // Even after the 62s pending finalize TTL expires, < 905s grace floor still protects it.
    h.clock.advance(120);
    assert!(h
        .authorizer
        .sweep_orphaned_published_objects(&h.scope, 0, 100)
        .unwrap()
        .is_empty());

    h.clock.advance(16 * 60);
    let expired = h.store.expire_abandoned_parts(h.clock.now());
    assert_eq!(expired.len(), 2); // `up-abandoned` + uncommitted `up-orphan-pub`
                                  // Stage 1: after >= 905 s grace, `POST /internal/blob/gc/sweep` marks ONLY the unreferenced
                                  // `orphan_pub_key` with `pending_delete_at` (never live `published_key`) and mints an
                                  // asymmetric ES256-signed deletion ticket using `GrantKeyRing` (never channel secret).
    let sweep_resp = h
        .authorizer
        .handle_gc_sweep(
            &h.auth_head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(260).to_string(),
                region: BlobRegion::Us,
                tenant_id: None,
                workspace_id: None,
                limit: 64,
            },
        )
        .unwrap();
    assert_eq!(sweep_resp.tickets.len(), 1);
    let ticket = sweep_resp.tickets[0].clone();
    let (_kid, ticket_claims) =
        verify_gc_ticket(&ticket.ticket_token, h.keys.read().unwrap().verify_keys())
            .expect("sweep ticket must verify under GrantKeyRing public ES256 key");
    assert_eq!(ticket_claims.storage_key, orphan_pub_key);
    assert_eq!(ticket_claims.tenant_id, h.scope.tenant_id);
    assert_eq!(ticket_claims.workspace_id, h.scope.workspace_id);
    assert_eq!(ticket_claims.region, BlobRegion::Us);
    assert_eq!(ticket_claims.aud, BlobRegion::Us.gc_ticket_audience());
    assert_ne!(ticket_claims.aud, BlobRegion::Us.gateway_audience());
    assert_eq!(
        ticket_claims.exp,
        ticket_claims.iat.plus(GC_TICKET_TTL_SECS)
    );
    // Already marked `pending_delete_at`, so an immediate repeat sweep returns empty.
    assert!(h
        .authorizer
        .sweep_orphaned_published_objects(&h.scope, 60, 100)
        .unwrap()
        .is_empty());

    // Stage 2: `POST /internal/blob/gc/confirm` verifies channel auth, ES256 ticket signature
    // against `GrantKeyRing` (allowing `MAX_GRANT_CLOCK_SKEW_SECS` at confirm), and exact
    // `pending_delete_at` equality; refused confirms return HTTP 409 Conflict (never 503).
    let bad_confirm_head = RequestHead::new(Method::Post, INTERNAL_GC_CONFIRM_PATH)
        .with_header("host", h.region.home_region().hostname())
        .with_header(CHANNEL_AUTH_HEADER, "wrong-channel-secret");
    let bad_confirm = h.authorizer.handle_confirm_delete(
        &bad_confirm_head,
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(27).to_string(),
            region: BlobRegion::Us,
            ticket_token: ticket.ticket_token.clone(),
        },
    );
    assert!(!bad_confirm.confirmed);
    assert_eq!(bad_confirm.http_status(), 403);

    // Forged ES256 ticket signed with a rogue private key is rejected with 403 InvalidGrant.
    let rogue_key = Es256KeyPair::generate(&OsRandom, "rogue-k1").unwrap();
    let forged_token = rogue_key.sign_gc_ticket(&ticket_claims).unwrap();
    let forged_confirm = h.authorizer.handle_confirm_delete(
        &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(271).to_string(),
            region: BlobRegion::Us,
            ticket_token: forged_token,
        },
    );
    assert!(!forged_confirm.confirmed);
    assert_eq!(forged_confirm.reason, BlobDenyReason::InvalidGrant);
    assert_eq!(forged_confirm.http_status(), 403);

    // Server-signed GC ticket carrying the user blob-grant audience (without `/gc`) is rejected.
    let mut wrong_aud_claims = ticket_claims.clone();
    wrong_aud_claims.aud = String::from(BlobRegion::Us.gateway_audience());
    let wrong_aud_token = h
        .keys
        .read()
        .unwrap()
        .active()
        .sign_gc_ticket(&wrong_aud_claims)
        .unwrap();
    let wrong_aud_confirm = h.authorizer.handle_confirm_delete(
        &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(2710).to_string(),
            region: BlobRegion::Us,
            ticket_token: wrong_aud_token,
        },
    );
    assert!(!wrong_aud_confirm.confirmed);
    assert_eq!(wrong_aud_confirm.reason, BlobDenyReason::WrongRegion);
    assert_eq!(wrong_aud_confirm.http_status(), 403);

    // Mismatched `pending_delete_at` or unmarked live key cannot be confirmed deleted.
    assert!(!h
        .authorizer
        .confirm_published_object_deleted(
            &h.scope,
            &ticket_claims.storage_key,
            ticket_claims.pending_delete_at.plus(1)
        )
        .unwrap());
    assert!(!h
        .authorizer
        .confirm_published_object_deleted(&h.scope, &published_key, ticket_claims.pending_delete_at)
        .unwrap());

    // Confirm beyond `exp + MAX_GRANT_CLOCK_SKEW_SECS` fails with 403 ExpiredGrant;
    // confirm at `exp + MAX_GRANT_CLOCK_SKEW_SECS` succeeds under server skew grace (200).
    let pre_confirm_now = h.clock.now();
    h.clock
        .set(ticket_claims.exp.plus(MAX_GRANT_CLOCK_SKEW_SECS + 1));
    let expired_confirm = h.authorizer.handle_confirm_delete(
        &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(272).to_string(),
            region: BlobRegion::Us,
            ticket_token: ticket.ticket_token.clone(),
        },
    );
    assert!(!expired_confirm.confirmed);
    assert_eq!(expired_confirm.reason, BlobDenyReason::ExpiredGrant);
    assert_eq!(expired_confirm.http_status(), 403);

    h.clock
        .set(ticket_claims.exp.plus(MAX_GRANT_CLOCK_SKEW_SECS));
    let ok_confirm = h.authorizer.handle_confirm_delete(
        &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(28).to_string(),
            region: BlobRegion::Us,
            ticket_token: ticket.ticket_token.clone(),
        },
    );
    assert!(ok_confirm.confirmed);
    assert_eq!(ok_confirm.reason, BlobDenyReason::Allowed);
    assert_eq!(ok_confirm.http_status(), 200);

    let replay_confirm = h.authorizer.handle_confirm_delete(
        &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
        &ConfirmDeleteBlobRequest {
            decision_id: Uuid::from_u128(281).to_string(),
            region: BlobRegion::Us,
            ticket_token: ticket.ticket_token,
        },
    );
    assert!(!replay_confirm.confirmed);
    assert_eq!(replay_confirm.reason, BlobDenyReason::VersionMismatch);
    assert_eq!(replay_confirm.http_status(), 409);
    h.clock.set(pre_confirm_now);

    // 3. DR older DB restore: external WORM ledger survives restore -> reconcile + rotate epoch.
    let stale_grant = h
        .issuer
        .issue(
            &h.caller(h.share_editor, &h.share_editor_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();
    h.authorizer
        .revoke_subject(&h.scope, h.doc_id, &h.share_editor_subject, h.owner)
        .unwrap();
    // Restore older DB snapshot — external WORM ledger is untouched!
    h.store.restore_db_snapshot(snapshot_before_revoke);
    let worm_entries = h.ledger.read_all().unwrap();
    assert_eq!(worm_entries.len(), 1);
    let next_epoch = h
        .authorizer
        .reconcile_after_restore(&worm_entries, h.owner)
        .unwrap();
    assert_eq!(next_epoch, 2);

    let stale_proof = h.proof_for(BlobMethod::Get, &stale_grant.grant_token, "p-stale");
    assert_eq!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(23).to_string(),
                    region: BlobRegion::Us,
                    grant_token: stale_grant.grant_token,
                    proof_token: stale_proof,
                    http_method: String::from("GET"),
                    range: Some(range),
                    content_length: None,
                    content_sha256: None,
                    staged_parts: None,
                },
            )
            .reason,
        BlobDenyReason::EpochMismatch
    );
    assert!(verify_audit_chain(
        &h.store.tenant_audit_log(h.scope.tenant_id)
    ));

    // 4. Epoch read failure refuses to issue or authorize (never falls back to epoch 1).
    h.store.set_epoch_read_failing(true);
    assert_eq!(
        h.issuer
            .issue(
                &h.caller(h.owner, &h.owner_subject),
                &IssueGrantRequest {
                    doc_id: h.doc_id,
                    method: BlobMethod::Get,
                    representation: BlobRepresentation::CiphertextChunk,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: None,
                    upload_id: None,
                    target_version: None,
                },
            )
            .unwrap_err(),
        BlobDenyReason::AuthorityUnavailable
    );
    h.store.set_epoch_read_failing(false);

    // 5. Finalize rejects staged part lists exceeding MAX_STAGED_PARTS.
    let too_many_parts: Vec<StagedPartRef> = (0..=MAX_STAGED_PARTS)
        .map(|i| StagedPartRef {
            part_index: i,
            range,
            sha256: sha256_hex(b"part"),
        })
        .collect();
    let too_many_manifest = compute_parts_manifest_sha256(&too_many_parts);
    let too_many_grant = h
        .issuer
        .issue(
            &h.caller(h.owner, &h.owner_subject),
            &IssueGrantRequest {
                doc_id: h.doc_id,
                method: BlobMethod::FinalizeUpload,
                representation: BlobRepresentation::StagedPart,
                range,
                cnf_jkt: h.client_key.jwk_thumbprint(),
                expected_sha256: Some(too_many_manifest),
                upload_id: Some(String::from("up-too-many")),
                target_version: Some(String::from("ver-too-many")),
            },
        )
        .unwrap();
    let too_many_proof = h.proof_for(
        BlobMethod::FinalizeUpload,
        &too_many_grant.grant_token,
        "p-too-many",
    );
    assert_eq!(
        h.authorizer
            .handle_authorize(
                &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                &AuthorizeBlobRequest {
                    decision_id: Uuid::from_u128(24).to_string(),
                    region: BlobRegion::Us,
                    grant_token: too_many_grant.grant_token,
                    proof_token: too_many_proof,
                    http_method: String::from("POST"),
                    range: None,
                    content_length: None,
                    content_sha256: None,
                    staged_parts: Some(too_many_parts),
                },
            )
            .reason,
        BlobDenyReason::OversizedBody
    );

    // 6. Rollback disables issuance immediately.
    h.store.set_rollout(RolloutMode::DenyFirst, false);
    assert_eq!(
        h.issuer
            .issue(
                &h.caller(h.owner, &h.owner_subject),
                &IssueGrantRequest {
                    doc_id: h.doc_id,
                    method: BlobMethod::Get,
                    representation: BlobRepresentation::CiphertextChunk,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: None,
                    upload_id: None,
                    target_version: None,
                },
            )
            .unwrap_err(),
        BlobDenyReason::RolloutClosed
    );
}

#[test]
fn gc_sweep_orders_scopes_by_oldest_orphan_and_returns_partial_batch_on_budget() {
    let h = DriveHarness::new(BlobRegion::Eu, 4096);
    let range = ByteInterval::new(0, 1023).unwrap();
    let regional_root = SecretBytes::random(&OsRandom, 32).unwrap();

    // Seed two additional workspaces (`scope_older`, `scope_newer`) while leaving `h.scope`
    // with ONLY a live committed object (no orphan).
    let scope_older = RlsScope {
        tenant_id: TenantId(Uuid::from_u128(0x2001)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2002)),
        region: HomeRegion::Eu,
    };
    let scope_newer = RlsScope {
        tenant_id: TenantId(Uuid::from_u128(0x3001)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x3002)),
        region: HomeRegion::Eu,
    };
    let doc_older = DocumentId(Uuid::from_u128(0x2003));
    let doc_newer = DocumentId(Uuid::from_u128(0x3003));
    let actor_older = ActorId(Uuid::from_u128(0x2004));
    let actor_newer = ActorId(Uuid::from_u128(0x3004));

    for (scope, doc_id, actor_id, subj, tag) in [
        (
            scope_older,
            doc_older,
            actor_older,
            "owner:older",
            b"older".as_slice(),
        ),
        (
            scope_newer,
            doc_newer,
            actor_newer,
            "owner:newer",
            b"newer".as_slice(),
        ),
    ] {
        let ws_keys = WorkspaceBlobKeys::derive_from_regional_root(
            HomeRegion::Eu,
            scope.tenant_id,
            scope.workspace_id,
            &regional_root,
        )
        .unwrap();
        h.store.upsert_document(BlobDocumentRow {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            object_version: String::from("ver-1"),
            home_region: HomeRegion::Eu,
            blob_id: ws_keys.compute_blob_id(BlobPurpose::Original, tag),
            storage_mac: ws_keys.compute_storage_mac(tag),
            total_bytes: 1024,
            watermarked_tile_blob_id: None,
            watermarked_tile_storage_mac: None,
            watermarked_tile_bytes: None,
        });
        h.store.upsert_access_grant(AccessGrantRow {
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id,
            subject_id: String::from(subj),
            actor_id,
            role: DocumentRole::Owner,
            view_only: false,
            generation: 1,
            revoked: false,
            share_expires_at: None,
        });
    }

    let stage_orphan = |scope: RlsScope,
                        doc_id: DocumentId,
                        actor_id: ActorId,
                        subj: &str,
                        upload_id: &str,
                        payload: &[u8],
                        id_base: u128|
     -> String {
        let sha = sha256_hex(payload);
        let caller = AuthenticatedCaller {
            request_id: RequestId(Uuid::from_u128(id_base)),
            scope,
            actor_id,
            subject_id: subj.to_owned(),
        };
        let put_grant = h
            .issuer
            .issue(
                &caller,
                &IssueGrantRequest {
                    doc_id,
                    method: BlobMethod::PutPart,
                    representation: BlobRepresentation::StagedPart,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: Some(sha.clone()),
                    upload_id: Some(upload_id.to_owned()),
                    target_version: Some(String::from("ver-orphan")),
                },
            )
            .unwrap();
        let put_proof = h.proof_for(
            BlobMethod::PutPart,
            &put_grant.grant_token,
            &format!("p-put-{id_base}"),
        );
        assert!(
            h.authorizer
                .handle_authorize(
                    &h.auth_head(INTERNAL_AUTHORIZE_PATH),
                    &AuthorizeBlobRequest {
                        decision_id: Uuid::from_u128(id_base + 1).to_string(),
                        region: BlobRegion::Eu,
                        grant_token: put_grant.grant_token,
                        proof_token: put_proof,
                        http_method: String::from("PUT"),
                        range: Some(range),
                        content_length: Some(1024),
                        content_sha256: Some(sha.clone()),
                        staged_parts: None,
                    },
                )
                .allowed
        );
        let parts = vec![StagedPartRef {
            part_index: 0,
            range,
            sha256: sha,
        }];
        let manifest = compute_parts_manifest_sha256(&parts);
        let fin_grant = h
            .issuer
            .issue(
                &caller,
                &IssueGrantRequest {
                    doc_id,
                    method: BlobMethod::FinalizeUpload,
                    representation: BlobRepresentation::StagedPart,
                    range,
                    cnf_jkt: h.client_key.jwk_thumbprint(),
                    expected_sha256: Some(manifest),
                    upload_id: Some(upload_id.to_owned()),
                    target_version: Some(String::from("ver-orphan")),
                },
            )
            .unwrap();
        let fin_proof = h.proof_for(
            BlobMethod::FinalizeUpload,
            &fin_grant.grant_token,
            &format!("p-fin-{id_base}"),
        );
        let prep = h.authorizer.handle_authorize(
            &h.auth_head(INTERNAL_AUTHORIZE_PATH),
            &AuthorizeBlobRequest {
                decision_id: Uuid::from_u128(id_base + 2).to_string(),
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
        prep.storage_key.unwrap()
    };

    // Stage `scope_older` FIRST, then advance 60 s and stage `scope_newer`.
    let key_older = stage_orphan(
        scope_older,
        doc_older,
        actor_older,
        "owner:older",
        "up-older",
        b"older-orphan-bytes",
        0x7000,
    );
    h.clock.advance(60);
    let key_newer = stage_orphan(
        scope_newer,
        doc_newer,
        actor_newer,
        "owner:newer",
        "up-newer",
        b"newer-orphan-bytes",
        0x8000,
    );

    // Advance past ORPHAN_SWEEP_MIN_GRACE_SECS so both orphans are eligible.
    h.clock.advance(ORPHAN_SWEEP_MIN_GRACE_SECS + 120);
    let older_than = UnixTime(h.clock.now().secs() - ORPHAN_SWEEP_MIN_GRACE_SECS);
    let candidates = h
        .store
        .list_gc_candidate_scopes(older_than, h.clock.now(), 100)
        .unwrap();
    // Candidate list excludes live-only `h.scope` and orders strictly oldest-first.
    assert_eq!(candidates, vec![scope_older, scope_newer]);

    // With a zero server time budget, `handle_gc_sweep` processes the first scope (`scope_older`),
    // hits the budget before starting `scope_newer`, and returns the already-minted ticket
    // cleanly instead of failing the whole batch and stranding marked rows without tickets.
    let budgeted_authorizer = BlobAuthorizer::new(
        HomeRegion::Eu,
        SecretBytes::from_slice(h.channel_secret.as_bytes()),
        h.keys.clone(),
        h.store.clone(),
        h.clock.clone(),
    )
    .unwrap()
    .with_gc_sweep_budget(std::time::Duration::ZERO);

    let partial = budgeted_authorizer
        .handle_gc_sweep(
            &h.auth_head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(0x9001).to_string(),
                region: BlobRegion::Eu,
                tenant_id: None,
                workspace_id: None,
                limit: 64,
            },
        )
        .unwrap();
    assert_eq!(partial.tickets.len(), 1);
    let (_, claims_1) = verify_gc_ticket(
        &partial.tickets[0].ticket_token,
        h.keys.read().unwrap().verify_keys(),
    )
    .unwrap();
    assert_eq!(claims_1.storage_key, key_older);
    assert_eq!(claims_1.workspace_id, scope_older.workspace_id);

    // Next sweep picks up `scope_newer` cleanly.
    let remainder = h
        .authorizer
        .handle_gc_sweep(
            &h.auth_head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(0x9002).to_string(),
                region: BlobRegion::Eu,
                tenant_id: None,
                workspace_id: None,
                limit: 64,
            },
        )
        .unwrap();
    assert_eq!(remainder.tickets.len(), 1);
    let (_, claims_2) = verify_gc_ticket(
        &remainder.tickets[0].ticket_token,
        h.keys.read().unwrap().verify_keys(),
    )
    .unwrap();
    assert_eq!(claims_2.storage_key, key_newer);
    assert_eq!(claims_2.workspace_id, scope_newer.workspace_id);
    // Sanity check `GcTicketClaims` fields are fully bound.
    let _: GcTicketClaims = claims_2;

    // Non-starvation test: suppose `scope_older`'s confirm keeps failing (we confirm `scope_newer`,
    // leave `scope_older` unconfirmed, and stage a fresh orphan in `scope_newer` BEFORE `scope_older`
    // is retried). After `scope_older` is swept again and its confirm fails, once grace elapses so
    // BOTH scopes are eligible, `GREATEST(created_at, COALESCE(pending_delete_at, -infinity))`
    // rotates stuck `scope_older` BEHIND untouched `scope_newer` so `limit = 1` gives `scope_newer`
    // a ticket instead of starving it!
    assert!(
        h.authorizer
            .handle_confirm_delete(
                &h.auth_head(INTERNAL_GC_CONFIRM_PATH),
                &ConfirmDeleteBlobRequest {
                    decision_id: Uuid::from_u128(0x9003).to_string(),
                    region: BlobRegion::Eu,
                    ticket_token: remainder.tickets[0].ticket_token.clone(),
                },
            )
            .confirmed
    );
    // Stage a new untouched orphan in `scope_newer` at `t_new`.
    h.clock.advance(60);
    let key_newer_2 = stage_orphan(
        scope_newer,
        doc_newer,
        actor_newer,
        "owner:newer",
        "up-newer-2",
        b"newer-orphan-bytes-2",
        0x8500,
    );
    // Advance past grace for `scope_older`'s previous mark (`t_prev + 905s`) while `key_newer_2`
    // is still inside its own grace window, then sweep `scope_older` again (confirm STILL fails!).
    h.clock.advance(ORPHAN_SWEEP_MIN_GRACE_SECS - 30);
    let stuck_retry = h
        .authorizer
        .handle_gc_sweep(
            &h.auth_head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(0x9004).to_string(),
                region: BlobRegion::Eu,
                tenant_id: None,
                workspace_id: None,
                limit: 1,
            },
        )
        .unwrap();
    assert_eq!(stuck_retry.tickets.len(), 1);
    let (_, stuck_claims) = verify_gc_ticket(
        &stuck_retry.tickets[0].ticket_token,
        h.keys.read().unwrap().verify_keys(),
    )
    .unwrap();
    assert_eq!(stuck_claims.storage_key, key_older);
    // Do NOT confirm `stuck_retry`! Now advance past grace so BOTH `scope_older` (older
    // `created_at`, newer `pending_delete_at`) and `scope_newer` (newer `created_at`, NULL
    // `pending_delete_at`) are eligible again.
    h.clock.advance(ORPHAN_SWEEP_MIN_GRACE_SECS + 60);
    let older_than_2 = UnixTime(h.clock.now().secs() - ORPHAN_SWEEP_MIN_GRACE_SECS);
    let rotated = h
        .store
        .list_gc_candidate_scopes(older_than_2, h.clock.now(), 100)
        .unwrap();
    assert_eq!(
        rotated,
        vec![scope_newer, scope_older],
        "stuck scope_older must rotate behind untouched scope_newer"
    );
    // Even with `limit: 1`, untouched `scope_newer` gets its ticket first!
    let fair_sweep = h
        .authorizer
        .handle_gc_sweep(
            &h.auth_head(INTERNAL_GC_SWEEP_PATH),
            &GcSweepRequest {
                decision_id: Uuid::from_u128(0x9005).to_string(),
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
        h.keys.read().unwrap().verify_keys(),
    )
    .unwrap();
    assert_eq!(fair_claims.storage_key, key_newer_2);
    assert_eq!(fair_claims.workspace_id, scope_newer.workspace_id);
}
