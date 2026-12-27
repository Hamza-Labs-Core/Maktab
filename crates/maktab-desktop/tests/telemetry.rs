use maktab_desktop::activation::parse;
use maktab_telemetry::{subscriber, TelemetryConfig};

#[test]
fn desktop_logs_only_fixed_categories() {
    let dir = tempfile::tempdir().unwrap();
    let sink = subscriber(TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    tracing::subscriber::with_default(sink, || {
        tracing::info!(name:"hub.dispatch",host="nosos",accepted=true,title="canary-name",url="canary-url",cookie="canary-cookie",otp="canary-otp",passcode="canary-passcode",capability="canary-link",key="canary-vault");
        tracing::info!(name:"audience.frame_source",host="canary-path",source="clean",frame="canary-notes");
        parse(&["canary-private-path".into()]).unwrap();
        tracing::info!(name:"credentials.operation",operation="unlock",failure="locked",store="canary-account",token="canary-token");
        tracing::info!(name:"oauth.outcome",failure="canary-code",url="canary-url",verifier="canary-verifier");
    });
    let mut logs = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        logs.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
    }
    assert!(
        logs.contains("activation.route") && logs.contains("unlock") && logs.contains("locked")
    );
    assert!(logs.contains("nosos") && logs.contains("clean"));
    assert!(!logs.contains("canary"));
}
