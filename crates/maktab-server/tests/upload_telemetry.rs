//! Dedicated integration binary for the upload, quota and audit telemetry canary.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

mod storage_support;
mod upload_support;

use maktab_crypto::sha256;
use maktab_protocol::upload::{Engine, Intake, LimitDimension};
use maktab_protocol::HomeRegion;
use maktab_server::worker::budgets::ScanResult;
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use storage_support::World;
use upload_support::{body, Pipeline};

const CANARY: &[u8] = b"CANARY-upload-plaintext-88e2";
const PEER: &[u8] = b"203.0.113.77";
const ORG: &[u8] = b"CANARY-org-hint";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn upload_quota_and_audit_secrets_never_reach_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("upload");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let p = Pipeline::new(HomeRegion::MeKsa);
    let (owner, ws, _) = p.world.provision();
    let tx = World::tx(&owner);
    let object = p.new_object(&owner, ws);
    let mut content = body(Engine::Nosos, 2048);
    content.extend_from_slice(CANARY);
    let digest = sha256(&content);

    // A rejected file, a scanner outage, then a clean publication.
    let rejected = p
        .reserve(&owner, ws, object, Engine::Wathaeq, content.len() as u64, 1)
        .unwrap()
        .upload_id;
    assert!(p.send(&owner, rejected, &content).is_err());
    let upload = p.upload(&owner, ws, object, Engine::Nosos, &content, 1);
    let staging = p.row(&owner, upload).staging.unwrap();
    p.scanner.set(ScanResult::Unavailable);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Quarantined));
    p.scanner.set(ScanResult::Clean);
    assert_eq!(p.supervisor.run_one(&tx, upload), Ok(Intake::Published));
    p.tick();

    // Throttling, a quota outage and a frozen audit chain.
    for _ in 0..11 {
        let _ = p.limiter.login_start(PEER, ORG);
    }
    let source = p.limiter.bucket(LimitDimension::LoginStartSource, PEER);
    for _ in 0..271 {
        let _ = p.limiter.api_call(owner.tenant, owner.actor, false);
    }
    p.quota.set_unavailable(true);
    assert!(p.reserve(&owner, ws, object, Engine::Nosos, 64, 2).is_err());
    p.quota.set_unavailable(false);
    p.world.clock.advance(121);
    assert!(p.reserve(&owner, ws, object, Engine::Nosos, 64, 2).is_err());
    p.tick();

    let mut secrets = vec![
        String::from("CANARY"),
        String::from("203.0.113"),
        hex(&digest),
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, digest),
        hex(&source.subject),
        hex(&staging.blob_ref.0),
        hex(&staging.sealed_digest),
        hex(&staging.salt.unwrap()),
        hex(&p.signer.public_key()),
    ];
    for checkpoint in p.audit_store_checkpoints(owner.tenant).iter().take(2) {
        secrets.push(hex(&checkpoint.signature));
        secrets.push(hex(&checkpoint.hash));
    }

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for secret in &secrets {
        assert!(
            !output.contains(secret.as_str()),
            "telemetry leaked a secret"
        );
    }
    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "outcome",
        "reason",
        "region",
        "tenant_id",
        "workspace_id",
        "doc_id",
        "actor_id",
        "request_id",
        "op_id",
        "engine",
        "size_bucket",
        "duration_ms",
    ];
    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for name in entry.as_object().unwrap().keys() {
            assert!(allowed.contains(&name.as_str()), "unexpected field {name}");
        }
        let event = entry["event"].as_str().unwrap_or_default().to_owned();
        if event.starts_with("upload.") {
            assert_eq!(entry["region"], "me-ksa", "{event}");
            assert_eq!(entry["tenant_id"], owner.tenant.0.to_string(), "{event}");
            assert_eq!(entry["doc_id"], object.0.to_string(), "{event}");
            assert!(entry["engine"].is_string(), "{event}");
        }
        events.push((
            event,
            entry["outcome"].as_str().unwrap_or_default().to_owned(),
            entry["reason"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    let has = |event: &str, outcome: &str, reason: &str| {
        events
            .iter()
            .any(|(e, o, r)| e == event && o == outcome && r == reason)
    };
    assert!(has("upload.reserve", "reserved", "none"));
    assert!(has("upload.reserve", "denied", "stale"));
    assert!(has("upload.receive", "rejected", "type"));
    assert!(has("upload.receive", "quarantined", "none"));
    assert!(has("upload.scan", "retry", "scanner"));
    assert!(has("upload.scan", "clean", "none"));
    assert!(has("upload.promote", "published", "none"));
    assert!(has("quota.charge", "throttled", "quota"));
    assert!(has("quota.charge", "unavailable", "store"));
    assert!(has("audit.checkpoint", "anchored", "none"));
    assert!(has("audit.checkpoint", "frozen", "stale"));
    assert!(output.contains("\"size_bucket\":\"le_64k\""));
    assert!(output.contains("\"duration_ms\":"));
    assert!(output.contains("\"engine\":\"nosos\""));
}
