//! Shared golden JSON wire-contract tests between Rust (`#[serde(deny_unknown_fields)]`)
//! and the Cloudflare Worker TypeScript implementation (`S03-01`).

#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::drive_gateway::{
    AuthorizeBlobRequest, AuthorizeBlobResponse, BlobGrantClaims, BlobProofClaims,
    CommitBlobRequest, CommitBlobResponse, ConfirmDeleteBlobRequest, ConfirmDeleteBlobResponse,
    GcSweepRequest, GcSweepResponse, GcTicketClaims,
};
use serde_json::Value;

const GOLDEN_JSON: &str =
    include_str!("../../../workers/edge-gateway/tests/fixtures/authorize-contract.json");

#[test]
fn rust_protocol_types_match_shared_worker_golden_contract_with_deny_unknown_fields() {
    let fixture: Value = serde_json::from_str(GOLDEN_JSON).unwrap();

    for req in fixture["authorize_requests"].as_array().unwrap() {
        let parsed: AuthorizeBlobRequest = serde_json::from_value(req.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *req);
        let mut with_extra = req.clone();
        with_extra["unexpected_body_bytes"] = Value::from("leak");
        assert!(serde_json::from_value::<AuthorizeBlobRequest>(with_extra).is_err());
    }

    for resp in fixture["authorize_responses"].as_array().unwrap() {
        let parsed: AuthorizeBlobResponse = serde_json::from_value(resp.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *resp);
        let mut with_extra = resp.clone();
        with_extra["raw_object"] = Value::from("leak");
        assert!(serde_json::from_value::<AuthorizeBlobResponse>(with_extra).is_err());
    }

    for req in fixture["commit_requests"].as_array().unwrap() {
        let parsed: CommitBlobRequest = serde_json::from_value(req.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *req);
        let mut with_extra = req.clone();
        with_extra["extra"] = Value::from(1);
        assert!(serde_json::from_value::<CommitBlobRequest>(with_extra).is_err());
    }

    for resp in fixture["commit_responses"].as_array().unwrap() {
        let parsed: CommitBlobResponse = serde_json::from_value(resp.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *resp);
    }

    for req in fixture["gc_sweep_requests"].as_array().unwrap() {
        let parsed: GcSweepRequest = serde_json::from_value(req.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *req);
        let mut with_extra = req.clone();
        with_extra["extra"] = Value::from(1);
        assert!(serde_json::from_value::<GcSweepRequest>(with_extra).is_err());
    }

    for resp in fixture["gc_sweep_responses"].as_array().unwrap() {
        let parsed: GcSweepResponse = serde_json::from_value(resp.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *resp);
    }

    let gc_claims: GcTicketClaims =
        serde_json::from_value(fixture["gc_ticket_claims"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&gc_claims).unwrap(),
        fixture["gc_ticket_claims"]
    );

    for req in fixture["confirm_delete_requests"].as_array().unwrap() {
        let parsed: ConfirmDeleteBlobRequest = serde_json::from_value(req.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *req);
        let mut with_extra = req.clone();
        with_extra["extra"] = Value::from(1);
        assert!(serde_json::from_value::<ConfirmDeleteBlobRequest>(with_extra).is_err());
    }

    for resp in fixture["confirm_delete_responses"].as_array().unwrap() {
        let parsed: ConfirmDeleteBlobResponse = serde_json::from_value(resp.clone()).unwrap();
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert_eq!(roundtrip, *resp);
    }

    let grant: BlobGrantClaims = serde_json::from_value(fixture["grant_claims"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&grant).unwrap(),
        fixture["grant_claims"]
    );

    let proof: BlobProofClaims = serde_json::from_value(fixture["proof_claims"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&proof).unwrap(),
        fixture["proof_claims"]
    );
}
