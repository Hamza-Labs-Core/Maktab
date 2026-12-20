//! Telemetry sentinel redaction of the web shell (`S01-01`).
//!
//! This test is alone in its binary. Its subscriber is scoped to one thread, and
//! `tracing` caches whether a callsite is enabled process-wide, so a sibling test that
//! reaches the same callsite first on another thread could switch the event off.

#![cfg(not(target_arch = "wasm32"))]

use maktab_web::files::{LocalSource, PickerMode};
use maktab_web::locale::Locale;
use maktab_web::session::{InMemorySessionPort, SessionSupervisor};

#[test]
fn shell_telemetry_redacts_filenames_urls_and_document_sentinels() {
    let dir = tempfile::tempdir().unwrap();
    let sub = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().to_path_buf(),
    })
    .unwrap();

    let secret_filename = "CONFIDENTIAL_تَقْرِير_SECRET_991.txt";
    let secret_body = b"TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";

    tracing::subscriber::with_default(sub, || {
        let mut sup =
            SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::Ar), &["ar-SA"]);
        let src = LocalSource::from_bytes(
            secret_filename,
            secret_body,
            1_700_000_001,
            PickerMode::Drop,
            false,
            64 * 1024 * 1024,
        )
        .unwrap();
        sup.enqueue_sources([src]).unwrap();
        sup.set_locale(Locale::En);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let logs = std::fs::read_to_string(entry.path()).unwrap();

    for forbidden in [
        "CONFIDENTIAL",
        "SECRET_991",
        "تَقْرِير",
        "TOP_SECRET_DOCUMENT_BODY",
        "VAULT_KEY_XYZ",
    ] {
        assert!(!logs.contains(forbidden), "telemetry leaked `{forbidden}`");
    }
    assert!(logs.contains(r#""event":"shell.mount""#));
    assert!(logs.contains(r#""event":"file.pick""#));
    assert!(logs.contains(r#""event":"locale.change""#));
    assert!(logs.contains(r#""engine":"nosos""#));
    assert!(logs.contains(r#""picker_mode":"drop""#));
}
