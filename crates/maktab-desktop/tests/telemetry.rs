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
        tracing::info!(name:"hub.select",account="canary-account",handle="canary-handle");
        tracing::info!(name:"hub.request",reference="canary-ref",token="canary-token");
        tracing::info!(name:"hub.recent",bookmark="canary-bookmark",title="canary-title",path="canary-path");
        tracing::info!(name:"ipc.result",request_id="canary-id",accepted=false);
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
    for event in [
        "hub.select",
        "hub.request",
        "hub.recent",
        "hub.dispatch",
        "ipc.result",
    ] {
        assert!(logs.contains(event));
    }
    assert!(!logs.contains("canary"));
}
