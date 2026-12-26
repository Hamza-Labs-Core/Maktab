#![cfg(feature = "cloud")]
use maktab_telemetry::{subscriber, TelemetryConfig};
#[test]
fn no_free_text_or_secret_fields() {
    let dir = tempfile::tempdir().unwrap();
    let sink = subscriber(TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    tracing::subscriber::with_default(sink, || {
        tracing::info!(name:"ui.intent",component="controller",action="canary",token="canary",otp="canary",passcode="canary",cookie="canary",capabilities="canary",url="canary",path="canary",vault_key="canary",peer="canary",comment="canary");
        let mut f = maktab_slint::geometry::Follow::default();
        f.start(123, 5);
        f.stop(maktab_slint::geometry::Stop::Wheel);
    });
    let logs = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(logs.contains("controller") && logs.contains("wheel"));
    assert!(!logs.contains("canary"));
}
