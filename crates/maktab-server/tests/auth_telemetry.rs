//! Dedicated integration binary for auth telemetry secret-canary verification.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_protocol::auth::ReturnRoute;
use maktab_server::http::origin::SESSION_COOKIE;
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use support::{set_cookie_value, Harness};

const LOGOUT_PATH: &str = "/auth/logout";

#[test]
fn secrets_never_reach_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("auth");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let harness = Harness::new();
    let mut secrets: Vec<String> = Vec::new();
    let started = harness.start(ReturnRoute::Drive).unwrap();
    for name in ["state", "nonce", "code_challenge"] {
        secrets.push(started.param(name));
    }
    secrets.push(started.login_cookie.clone());
    let target = harness.idp.authorize(&started.location, &harness.subject);
    let head = harness.callback_head(&target, &started.login_cookie);
    let response = harness.rp.callback(&head).unwrap();
    let cookie = set_cookie_value(&response, SESSION_COOKIE).unwrap();
    let csrf = harness.bootstrap(&cookie).csrf_token;
    // Rejections: replayed callback and a forged nonce.
    assert!(harness.rp.callback(&head).is_err());
    harness
        .idp
        .patch_claim("nonce", Value::from("CANARY-forged-nonce"));
    assert!(harness.login(ReturnRoute::Home).is_err());
    harness.idp.clear_overrides();
    harness.idp.set_revoke_outage(true);
    harness
        .rp
        .sessions()
        .logout(&harness.mutation(LOGOUT_PATH, &cookie, &csrf))
        .unwrap();
    secrets.push(cookie);
    secrets.push(csrf);
    for issued in harness.idp.issued() {
        secrets.push(issued.code);
        secrets.push(issued.access_token);
        secrets.extend(issued.refresh_token);
        let signature = issued.id_token.rsplit('.').next().unwrap().to_owned();
        secrets.push(issued.id_token);
        secrets.push(signature);
    }
    secrets.push(harness.client_secret.clone());
    secrets.push(harness.subject.clone());
    secrets.push(harness.idp.sid());
    secrets.push(String::from("synthetic.user@example.test"));
    secrets.push(String::from("CANARY"));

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
        "environment",
        "region",
        "upstream",
        "tenant_id",
        "actor_id",
        "request_id",
        "duration_ms",
        "attempts",
    ];
    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for key in entry.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
        events.push((
            entry["event"].as_str().unwrap_or_default().to_owned(),
            entry["outcome"].as_str().unwrap_or_default().to_owned(),
            entry["reason"].as_str().unwrap_or_default().to_owned(),
        ));
    }
    let has = |event: &str, outcome: &str, reason: &str| {
        events
            .iter()
            .any(|(e, o, r)| e == event && o == outcome && r == reason)
    };
    assert!(has("auth.start", "started", ""));
    assert!(has("oidc.keys", "refreshed", ""));
    assert!(has("oidc.keys", "accepted", ""));
    assert!(has("auth.callback", "established", ""));
    assert!(has("auth.callback", "rejected", "invalid_transaction"));
    assert!(has("auth.callback", "rejected", "invalid_claims"));
    assert!(has("session.end", "revoked", "logout"));
    assert!(output.contains("\"upstream\":\"failed\""));
}
