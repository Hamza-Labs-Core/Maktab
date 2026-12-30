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
        tracing::info!(name:"hub.select",accepted=false,account="canary-account",handle="canary-handle");
        tracing::info!(name:"hub.request",accepted=true,reference="canary-ref",token="canary-token");
        tracing::info!(name:"hub.recent",accepted=true,bookmark="canary-bookmark",title="canary-title",path="canary-path");
        tracing::info!(name:"ipc.result",request_id="canary-id",accepted=false);
        #[cfg(any(feature = "cloud", feature = "hub-ipc"))]
        exercise_receiver();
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
    assert!(logs.contains("hub.dispatch") && logs.contains("ipc.result"));
    // The synthetic canaries have the opposite outcomes from exercise_receiver.
    // Each event must retain its own boolean, including a false value.
    for (event, accepted) in [
        ("hub.select", false),
        ("hub.request", true),
        ("hub.recent", true),
    ] {
        let marker = format!(r#""event":"{event}""#);
        let outcome = format!(r#""accepted":{accepted}"#);
        assert!(logs
            .lines()
            .any(|line| line.contains(&marker) && line.contains(&outcome)));

        #[cfg(any(feature = "cloud", feature = "hub-ipc"))]
        {
            let outcomes: Vec<_> = logs
                .lines()
                .filter(|line| line.contains(&marker))
                .map(|line| {
                    let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                    entry["accepted"].as_bool().expect("boolean IPC outcome")
                })
                .collect();
            assert_eq!(outcomes, [accepted, !accepted], "{event}");
        }
    }
    assert!(!logs.contains("canary"));
    assert!(!logs.contains("11111111-1111-1111-1111-111111111111"));
}

#[cfg(any(feature = "cloud", feature = "hub-ipc"))]
fn exercise_receiver() {
    use maktab_desktop::ipc::*;
    use maktab_protocol::{AppType, HomeRegion};
    use std::process::ExitCode;
    use uuid::Uuid;
    const SECRET: Uuid = Uuid::from_u128(0x11111111111111111111111111111111);
    struct Host(Router);
    struct Store;
    impl ReplayStore for Store {
        fn reserve(&mut self, _: Uuid, _: u64, _: u64) -> Result<(), Rejected> {
            Err(Rejected)
        }
    }
    impl HubHost for Host {
        fn authenticate_parent(&mut self) -> Result<AppType, Rejected> {
            Ok(AppType::Rosoom)
        }
        fn select_scope(&mut self) -> Result<Scope, Rejected> {
            Ok(Scope {
                handle: SECRET,
                workspace: SECRET,
                region: HomeRegion::Eu,
                expires: u64::MAX,
                sequence: 0,
                account: "canary-account".into(),
                shared: vec![],
                local: vec![Recent {
                    doc: SECRET,
                    title: "canary-title".into(),
                    app: AppType::Rosoom,
                }],
            })
        }
        fn router(&mut self) -> Result<&mut Router, Rejected> {
            Ok(&mut self.0)
        }
        fn accept_request(&mut self, _: Action) -> (Outcome, Option<u32>) {
            panic!()
        }
        fn accept_recent(&mut self, _: Uuid) -> Outcome {
            panic!()
        }
    }
    let mut host = Host(
        Router::scoped(AppType::Rosoom, SECRET)
            .unwrap()
            .with_replay_store(Store),
    );
    assert_eq!(
        run_child_mode(
            HubMode::Select,
            &mut host,
            std::io::empty(),
            std::io::sink()
        ),
        ExitCode::SUCCESS
    );
    let mut frame = Vec::new();
    write_frame(
        &mut frame,
        &serde_json::json!({"bookmark":SECRET,"token":"canary-token","path":"canary-path"}),
    )
    .unwrap();
    for mode in [HubMode::Request, HubMode::Recent] {
        assert_eq!(
            run_child_mode(mode, &mut host, frame.as_slice(), std::io::sink()),
            ExitCode::FAILURE
        );
    }
}
