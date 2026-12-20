//! Dedicated integration binary for S03-01 Drive blob gateway telemetry redaction.

#![cfg(not(target_arch = "wasm32"))]

use maktab_crypto::blob::WorkspaceBlobKeys;
use maktab_crypto::blob_grant::{grant_token_hash, Es256KeyPair};
use maktab_crypto::{OsRandom, SecretBytes};
use maktab_protocol::auth::UnixTime;
use maktab_protocol::drive::BlobPurpose;
use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, BlobMethod, BlobProofClaims, BlobRegion, BlobRepresentation,
    ByteInterval, CHANNEL_AUTH_HEADER, INTERNAL_AUTHORIZE_PATH,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, RequestId, TenantId, WorkspaceId,
};
use maktab_server::clock::{Clock, ManualClock};
use maktab_server::drive::gateway::authorize_blob::BlobAuthorizer;
use maktab_server::drive::gateway::grants::{
    AuthenticatedCaller, BlobGrantIssuer, IssueGrantRequest,
};
use maktab_server::drive::gateway::{
    AccessGrantRow, BlobDocumentRow, GrantKeyRing, InMemoryDriveStore, ObjectLockedLedgerSink,
    RlsScope,
};
use maktab_server::http::{Method, RequestHead};
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

#[test]
fn drive_blob_gateway_secrets_never_reach_file_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("drive-gateway");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();

    let clock = Arc::new(ManualClock::new(UnixTime(1_900_000_000)));
    let signing = Es256KeyPair::generate(&OsRandom, "eu-canary-k1").unwrap();
    let keys = Arc::new(RwLock::new(GrantKeyRing::new(signing)));
    let regional_root = SecretBytes::from_slice(b"CANARY_REGIONAL_ROOT_SECRET_0123");
    let ledger = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu));
    let store = Arc::new(InMemoryDriveStore::with_regional_root(
        BlobRegion::Eu,
        regional_root.clone(),
        ledger,
    ));
    store.set_rollout(maktab_protocol::drive_gateway::RolloutMode::Enabled, true);
    let channel_secret = String::from("CANARY_CHANNEL_SECRET_0123456789abcdef0123456789");

    let issuer = BlobGrantIssuer::new(
        HomeRegion::Eu,
        keys.clone(),
        store.clone(),
        clock.clone(),
        Arc::new(OsRandom),
    )
    .unwrap();
    let authorizer = BlobAuthorizer::new(
        HomeRegion::Eu,
        SecretBytes::from_slice(channel_secret.as_bytes()),
        keys,
        store.clone(),
        clock.clone(),
    )
    .unwrap();

    let scope = RlsScope {
        tenant_id: TenantId(Uuid::from_u128(0xaa01)),
        workspace_id: WorkspaceId(Uuid::from_u128(0xbb01)),
        region: HomeRegion::Eu,
    };
    let doc_id = DocumentId(Uuid::from_u128(0xcc01));
    let owner = ActorId(Uuid::from_u128(0xdd01));
    let subject_id = String::from("CANARY_SUBJECT_ID");
    let ws_keys = WorkspaceBlobKeys::derive_from_regional_root(
        HomeRegion::Eu,
        scope.tenant_id,
        scope.workspace_id,
        &regional_root,
    )
    .unwrap();

    store.upsert_document(BlobDocumentRow {
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        doc_id,
        object_version: String::from("CANARY_OBJECT_VERSION"),
        home_region: HomeRegion::Eu,
        blob_id: ws_keys.compute_blob_id(BlobPurpose::Original, b"CANARY_PLAINTEXT"),
        storage_mac: ws_keys.compute_storage_mac(b"CANARY_SEALED_MKS1"),
        total_bytes: 4096,
        watermarked_tile_blob_id: None,
        watermarked_tile_storage_mac: None,
        watermarked_tile_bytes: None,
    });
    store.upsert_access_grant(AccessGrantRow {
        tenant_id: scope.tenant_id,
        workspace_id: scope.workspace_id,
        doc_id,
        subject_id: subject_id.clone(),
        actor_id: owner,
        role: DocumentRole::Owner,
        view_only: false,
        generation: 1,
        revoked: false,
        share_expires_at: None,
    });

    let client = Es256KeyPair::generate(&OsRandom, "client-canary").unwrap();
    let range = ByteInterval::new(0, 4095).unwrap();
    let granted = issuer
        .issue(
            &AuthenticatedCaller {
                request_id: RequestId(Uuid::from_u128(0xee01)),
                scope,
                actor_id: owner,
                subject_id: subject_id.clone(),
            },
            &IssueGrantRequest {
                doc_id,
                method: BlobMethod::Get,
                representation: BlobRepresentation::CiphertextChunk,
                range,
                cnf_jkt: client.jwk_thumbprint(),
                expected_sha256: None,
                upload_id: None,
                target_version: None,
            },
        )
        .unwrap();

    let proof = client
        .sign_blob_proof(&BlobProofClaims {
            jti: String::from("CANARY_PROOF_NONCE"),
            htm: String::from("GET"),
            htu: BlobRegion::Eu.blob_url(BlobMethod::Get),
            iat: clock.now(),
            grant_hash: grant_token_hash(&granted.grant_token),
        })
        .unwrap();

    let head = RequestHead::new(Method::Post, INTERNAL_AUTHORIZE_PATH)
        .with_header("host", HomeRegion::Eu.hostname())
        .with_header(CHANNEL_AUTH_HEADER, &channel_secret);
    let resp = authorizer.handle_authorize(
        &head,
        &AuthorizeBlobRequest {
            decision_id: Uuid::from_u128(0xff01).to_string(),
            region: BlobRegion::Eu,
            grant_token: granted.grant_token.clone(),
            proof_token: proof.clone(),
            http_method: String::from("GET"),
            range: Some(range),
            content_length: None,
            content_sha256: None,
            staged_parts: None,
        },
    );
    assert!(resp.allowed);
    let storage_key = resp.storage_key.unwrap();
    assert!(storage_key.starts_with(&format!("workspaces/{}/blobs/", scope.workspace_id.0)));
    authorizer
        .revoke_subject(&scope, doc_id, &subject_id, owner)
        .unwrap();

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }

    for canary in [
        "CANARY",
        granted.grant_token.as_str(),
        proof.as_str(),
        storage_key.as_str(),
        channel_secret.as_str(),
    ] {
        assert!(!output.contains(canary), "telemetry leaked canary");
    }

    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        events.push(entry["event"].as_str().unwrap_or_default().to_owned());
    }
    assert!(events.iter().any(|e| e == "drive.blob_grant"));
    assert!(events.iter().any(|e| e == "drive.blob_authorize"));
    assert!(events.iter().any(|e| e == "drive.blob_revoke"));
}
