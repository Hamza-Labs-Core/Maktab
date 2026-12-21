//! Telemetry redaction gate for S01-06 (`scene.open`, `scene.commit`, `scene.partial`,
//! `present.state`, `scene.export`).
//!
//! Verifies that allowlisted fields pass cleanly while injected sentinels (labels,
//! XML, speaker notes, URLs, handshakes/nonces, and raw exceptions) are dropped.
#![cfg(not(target_arch = "wasm32"))]

use maktab_telemetry::{subscriber, TelemetryConfig};
use tempfile::tempdir;

#[test]
fn s01_06_telemetry_allows_safe_fields_and_strips_all_sensitive_sentinels() {
    let dir = tempdir().unwrap();
    let sub = subscriber(TelemetryConfig {
        log_dir: dir.path().to_path_buf(),
    })
    .unwrap();

    let sentinels = [
        "SECRET_LABEL_SENTINEL_111",
        "SECRET_XML_SENTINEL_222",
        "SECRET_NOTES_SENTINEL_333",
        "https://tracker.invalid/secret-url-444",
        "SECRET_NONCE_HEX_555",
        "TypeError: raw exception stack 666",
    ];

    tracing::subscriber::with_default(sub, || {
        tracing::info!(
            name: "scene.open",
            engine = "rosoom",
            action = "open",
            outcome = "ok",
            format = "drawio",
            label = sentinels[0],
            xml = sentinels[1],
            "diagram opened"
        );
        tracing::info!(
            name: "scene.commit",
            engine = "rosoom",
            action = "connect",
            outcome = "ok",
            label = sentinels[0],
            "scene op committed"
        );
        tracing::warn!(
            name: "scene.partial",
            engine = "rosoom",
            frame_mode = "straight_rgba8",
            outcome = "partial",
            url = sentinels[3],
            "partial scene frame"
        );
        tracing::info!(
            name: "present.state",
            engine = "shara2e7",
            action = "present_start",
            present_state = "live",
            fallback_reason = "popup_denied",
            outcome = "ok",
            notes = sentinels[2],
            nonce = sentinels[4],
            error = sentinels[5],
            "presenter state changed"
        );
        tracing::info!(
            name: "scene.export",
            engine = "shara2e7",
            action = "export",
            format = "pptx",
            outcome = "ok",
            notes = sentinels[2],
            "scene exported"
        );
        // Engine-internal targets must be dropped completely.
        tracing::info!(
            target: "rosoom_core::parse",
            engine = "rosoom",
            outcome = "ok",
            "internal rosoom trace must not escape"
        );
        tracing::info!(
            target: "shara2e7_render::svg",
            engine = "shara2e7",
            outcome = "partial",
            "internal shara2e7 trace must not escape"
        );
    });

    let mut output = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            output.push_str(&std::fs::read_to_string(path).unwrap());
        }
    }

    for expected in [
        "\"event\":\"scene.open\"",
        "\"event\":\"scene.commit\"",
        "\"event\":\"scene.partial\"",
        "\"event\":\"present.state\"",
        "\"event\":\"scene.export\"",
        "\"action\":\"connect\"",
        "\"frame_mode\":\"straight_rgba8\"",
        "\"present_state\":\"live\"",
        "\"fallback_reason\":\"popup_denied\"",
    ] {
        assert!(
            output.contains(expected),
            "missing expected allowlisted field {expected} in:\n{output}"
        );
    }

    for sentinel in sentinels {
        assert!(
            !output.contains(sentinel),
            "sensitive sentinel leaked to telemetry: {sentinel}\n{output}"
        );
    }
    assert!(!output.contains("internal rosoom trace"));
    assert!(!output.contains("internal shara2e7 trace"));
}
