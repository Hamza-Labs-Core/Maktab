//! Shell-realm telemetry. This is the only test of its binary: a scoped subscriber
//! misses events whose callsites another test thread registered first.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/worker.rs");
}
use shared::*;

#[test]
fn shell_events_carry_only_allowlisted_codes_and_no_document_content() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    let mut fingerprints = Vec::new();
    let pack = base_pack();
    tracing::subscriber::with_default(subscriber, || {
        let mut loader = PackLoader::new(&manifest(&pack));
        loader.request(PackId::Base);
        let mut corrupt = pack.compressed.clone();
        corrupt[4] ^= 1;
        loader.cache_read(PackId::Base, Ok(Some(corrupt)));
        loader.fetched(PackId::Base, Ok(pack.compressed.clone()));

        let mut rig = Rig::new(WebEngine::Nosos);
        let source = format!("{SENTINEL}\nسري {SENTINEL}");
        let actions = rig.sup.start(DocSource::Bytes {
            format: LocalFormat::PlainText,
            bytes: Rc::from(source.as_bytes()),
        });
        rig.run(actions);
        rig.edit(insert(0, SENTINEL));
        fingerprints.push(rig.sup.fingerprint());
        rig.fault(Fault::WorkerError);
        rig.fault(Fault::MessageError);
        let actions = rig.sup.retry();
        rig.run(actions);
        rig.tamper = true;
        rig.fault(Fault::Watchdog);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    assert!(!output.contains(SENTINEL));
    assert!(!output.contains("سري"));
    assert!(!output.contains("SESSION-NONCE"));
    assert!(!output.contains("/assets/"));
    for fingerprint in &fingerprints {
        assert!(!output.contains(&hex(fingerprint)));
        assert!(!output.contains(&hex(&fingerprint[..8])));
    }
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let named = |name: &str| -> Vec<&serde_json::Value> {
        events
            .iter()
            .filter(|event| event["event"] == name)
            .collect()
    };

    let verified = named("pack.verify");
    assert!(verified.iter().any(|event| event["source"] == "cache"
        && event["outcome"] == "evicted"
        && event["code"] == "corrupt_pack"));
    assert!(verified.iter().any(|event| event["source"] == "network"
        && event["outcome"] == "ok"
        && event["pack_id"] == "base"
        && event["manifest_sha256"] == MANIFEST_SHA
        && event["byte_len"] == pack.key.br_len));

    // Both realms report `worker.start`: one line each per generation.
    let starts = named("worker.start");
    assert!(starts.iter().all(|event| event["engine"] == "nosos"
        && event["mode"] == "straight_rgba8"
        && event["outcome"] == "ok"));
    assert!(starts.iter().any(|event| event["generation"] == 3));

    let traps = named("worker.trap");
    let faults: Vec<(&str, &str)> = traps
        .iter()
        .map(|event| {
            (
                event["fault"].as_str().unwrap(),
                event["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        faults,
        [
            ("worker_error", "restarted"),
            ("message_error", "stopped"),
            ("watchdog", "restarted")
        ]
    );
    assert!(traps.iter().all(|event| event["code"] == "trap"));

    let replays = named("worker.replay");
    let outcomes: Vec<&str> = replays
        .iter()
        .map(|event| event["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["recovered", "recovered", "diverged"]);
    assert!(replays.iter().all(|event| event["replay_count"] == 1));

    // Every line is correlated by ephemeral identifiers only.
    for event in traps.iter().chain(&replays) {
        assert!(event["request_id"].is_string() || event["request_id"].is_number());
        let allowed = [
            "timestamp_ms",
            "level",
            "event",
            "request_id",
            "op_id",
            "engine",
            "generation",
            "fault",
            "outcome",
            "code",
            "replay_count",
        ];
        for key in event.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
    }
}
