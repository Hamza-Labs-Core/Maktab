//! Dedicated integration binary for the S08-02 sign telemetry canary.
//!
//! Runs in its own process so no concurrent unsubscribed test threads can race on
//! `tracing-core` static callsite interest registration.

#![cfg(not(target_arch = "wasm32"))]

mod support;

use maktab_sign_pki::{DssEvidence, DssStore, PadesVerifier, UnixTime, VerifierConfig};
use maktab_telemetry::TelemetryConfig;
use serde_json::Value;
use std::fs;
use support::*;

fn hex(bytes: &[u8]) -> (String, String) {
    let lower: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let upper = lower.to_uppercase();
    (lower, upper)
}

#[test]
fn sign_telemetry_carries_codes_only() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("sign");
    maktab_telemetry::init_telemetry(TelemetryConfig {
        log_dir: log_dir.clone(),
    })
    .unwrap();

    let pki = Pki::new();
    let signature = signed_revision(&pki, 1, Some((&pki.tsa, SIGNED_AT)));
    let dss = pki.lt_evidence(OcspSpec::good(SIGNED_AT + HOUR));
    let mut store = DssStore::new();
    store.merge(&dss).unwrap();
    let oversized = DssEvidence {
        certs: vec![vec![0x30; maktab_sign_pki::MAX_CERT_BYTES + 1]],
        ..Default::default()
    };
    assert!(store.merge(&oversized).is_err());
    let stamp = doc_timestamp(&pki.tsa, 2, NOW - 10 * DAY);
    let verifier = PadesVerifier::new(VerifierConfig::new(pki.trust.clone(), UnixTime(NOW)));
    let outcomes = verifier.verify_document(&[
        signature.slices(None, Some(&dss)),
        stamp.slices(Some(&dss), Some(&dss)),
    ]);
    assert!(outcomes.iter().all(|outcome| outcome.status().is_valid()));
    // A rejected revision still logs only codes.
    let mut tampered = signed_revision(&pki, 3, None);
    tampered.after.extend_from_slice(LEAF_CN.as_bytes());
    assert!(!verifier.verify_document(&[tampered.slices(None, None)])[0]
        .status()
        .is_valid());

    let mut secrets: Vec<String> = vec![LEAF_CN.to_owned()];
    secrets.extend(
        LEAF_CN
            .split(' ')
            .filter(|part| part.len() > 3)
            .map(str::to_owned),
    );
    for cert in [
        &pki.leaf,
        &pki.inter,
        &pki.root,
        &pki.tsa.cert,
        &pki.responder,
    ] {
        let (lower, upper) = hex(cert.cert.serial());
        secrets.push(lower);
        secrets.push(upper);
    }
    let (digest, _) = hex(signature.slices(None, None).range_digest.as_slice());
    secrets.push(digest);
    secrets.push(String::from("Synthetic"));

    let mut output = String::new();
    for entry in fs::read_dir(&log_dir).unwrap() {
        output.push_str(&fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    for secret in &secrets {
        assert!(
            !output.contains(secret.as_str()),
            "sign telemetry leaked an identifier"
        );
    }

    let allowed = [
        "timestamp_ms",
        "level",
        "event",
        "outcome",
        "reason",
        "revision",
        "policy_version",
        "trust_version",
        "kind",
        "profile",
        "evidence_age_bucket",
    ];
    let mut events = Vec::new();
    for line in output.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for key in entry.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
        events.push(entry);
    }
    let has = |event: &str, field: &str, value: &str| {
        events
            .iter()
            .any(|entry| entry["event"] == event && entry[field] == value)
    };
    assert!(has("pki.attrs", "outcome", "built"));
    assert!(has("pki.attrs", "outcome", "assembled"));
    assert!(has("tsa.check", "outcome", "valid"));
    assert!(has("dss.merge", "outcome", "merged"));
    assert!(has("dss.merge", "reason", "evidence_limit"));
    assert!(has("verify.path", "outcome", "valid"));
    assert!(has("verify.revision", "profile", "b_lta"));
    assert!(has("verify.revision", "kind", "doc_timestamp"));
    assert!(has("verify.revision", "reason", "message_digest_mismatch"));
    assert!(has("verify.revision", "evidence_age_bucket", "le_365d"));
    assert!(events
        .iter()
        .any(|entry| entry["event"] == "verify.revision" && entry["trust_version"] == 7));
}
