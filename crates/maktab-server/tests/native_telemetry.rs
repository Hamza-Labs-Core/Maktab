//! Dedicated integration binary for native auth telemetry secret-canary verification.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_protocol::native::NativeClientKind;
use maktab_server::auth::native::device_code::DevicePoll;
use maktab_server::http::{Method, RequestHead};
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use support::native::{Attempt, DeviceAnswer, Installation, Native, LOOPBACK};

#[test]
fn native_secrets_never_reach_telemetry() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("native");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();
    let native = Native::new();
    let installation = Installation::new();
    let mut secrets: Vec<String> = Vec::new();

    // Successful exchange.
    let attempt = Attempt::new();
    let (url, tx) = native
        .start(&installation, &attempt, NativeClientKind::Desktop, LOOPBACK)
        .unwrap();
    let (code, _) = native.idp.authorize(&url, &native.h.subject);
    let tokens = native
        .exchange(&installation, tx, &code, &attempt.state, &attempt.verifier)
        .unwrap();
    secrets.extend([
        attempt.verifier.clone(),
        attempt.state.clone(),
        attempt.nonce.clone(),
        code.clone(),
        tokens.access_token.clone(),
        tokens.refresh_token.clone(),
    ]);
    // Rejections: replayed transaction, foreign proof, reused refresh.
    assert!(native
        .exchange(&installation, tx, &code, &attempt.state, &attempt.verifier)
        .is_err());
    native
        .authority
        .authorize(&native.resource(&installation, &tokens.access_token, "/api/me"))
        .unwrap();
    assert!(native
        .authority
        .authorize(&native.resource(&Installation::new(), &tokens.access_token, "/api/me"))
        .is_err());
    let rotated = native
        .refresh_with(&native.authority, &installation, &tokens.refresh_token)
        .unwrap();
    secrets.push(rotated.refresh_token.clone());
    secrets.push(rotated.access_token.clone());
    assert!(native
        .refresh_with(&native.authority, &installation, &tokens.refresh_token)
        .is_err());

    // Device code, with an approval.
    assert!(native
        .device_start(&Installation::new(), NativeClientKind::Mobile)
        .is_err());
    let desktop = Installation::new();
    let device_tx = native
        .device_start(&desktop, NativeClientKind::Desktop)
        .unwrap();
    native.idp.set_device_answer(DeviceAnswer::Approve);
    let DevicePoll::Approved(device_tokens) = native.poll(&desktop, device_tx).unwrap() else {
        panic!("approved");
    };
    secrets.push(device_tokens.access_token.clone());
    secrets.push(device_tokens.refresh_token.clone());

    // A garbage proof header with a canary.
    let head = RequestHead::new(Method::Get, "/api/me")
        .with_header("host", native.h.site().host())
        .with_header("authorization", "DPoP CANARY-token")
        .with_header("dpop", "CANARY.proof.value");
    assert!(native.authority.authorize(&head).is_err());

    // Upstream back-channel logout: a session with no native families is not a native
    // revocation; the real one is, exactly once.
    native
        .h
        .rp
        .sessions()
        .add_sid_revocation(std::sync::Arc::new(
            maktab_server::auth::native::NativeSidRevocation::new(
                native.store.clone(),
                maktab_protocol::HomeRegion::Eu,
            ),
        ));
    let unknown = maktab_protocol::auth::UpstreamSid::new("sid-without-native-families").unwrap();
    native
        .h
        .rp
        .sessions()
        .revoke_upstream_sid(&unknown)
        .unwrap();
    let sid = maktab_protocol::auth::UpstreamSid::new(&native.idp.sid).unwrap();
    native.h.rp.sessions().revoke_upstream_sid(&sid).unwrap();

    {
        let state = native.idp.state();
        secrets.extend(state.upstream_refresh.iter().cloned());
        secrets.extend(state.device_codes.keys().cloned());
    }
    secrets.push(native.idp.sid.clone());
    secrets.push(native.h.subject.clone());
    secrets.push(String::from("WDJB-MJHT"));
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
    assert!(has("native.start", "started", "none"));
    assert!(has("native.exchange", "issued", "none"));
    assert!(has("native.exchange", "rejected", "invalid_grant"));
    assert!(has("native.proof", "authorized", "none"));
    assert!(has("native.proof", "rejected", "invalid_dpop_proof"));
    assert!(has("native.proof", "rejected", "invalid_token"));
    assert!(has("native.refresh", "rotated", "none"));
    assert!(has("native.refresh", "reused", "invalid_grant"));
    assert!(has("native.device", "rejected", "access_denied"));
    assert!(has("native.poll", "approved", "none"));
    assert_eq!(
        events
            .iter()
            .filter(|(e, o, _)| e == "native.revoke" && o == "revoked")
            .count(),
        1,
        "only the logout that ended native families is a native revocation"
    );
}
