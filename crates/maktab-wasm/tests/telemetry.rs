//! Worker-realm telemetry. This is the only test of its binary: a scoped subscriber
//! misses events whose callsites another test thread registered first.
#![cfg(not(target_arch = "wasm32"))]

mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/replay.rs");
}
use shared::*;

/// Worker-realm telemetry carries only allowlisted enums and bounded counters.
#[test]
fn worker_events_are_emitted_without_document_content() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    let mut fingerprints = Vec::new();
    tracing::subscriber::with_default(subscriber, || {
        let source = format!("{SENTINEL}\nسري {SENTINEL}");
        let mut worker = Harness::new(WebEngine::Nosos);
        worker.session = *b"SESSION-NONCE-16";
        worker.hello(WebEngine::Nosos, false);
        // A rejected pack and then the real one.
        let base = base_pack();
        let mut corrupt = base.compressed.clone();
        corrupt[3] ^= 0x10;
        worker.send(Request::Install(base.key), Some(&corrupt));
        worker.install(&base);
        let Reply::Opened(meta) = worker.send(
            Request::Open {
                format: LocalFormat::PlainText,
                len: source.len() as u32,
            },
            Some(source.as_bytes()),
        ) else {
            panic!("open failed");
        };
        fingerprints.push(meta.fingerprint);
        fingerprints.extend(run(&mut worker, &[text(1, 0, 0, SENTINEL)]));
        frame(&mut worker);
        // Failures carry a typed code only.
        worker.send(Request::Apply(text(2, 1, 0, SENTINEL)), None);
        worker.raw(SENTINEL.as_bytes(), None);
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
    let start = named("worker.start");
    assert_eq!(start.len(), 1);
    assert_eq!(start[0]["engine"], "nosos");
    assert_eq!(start[0]["generation"], 1);
    assert_eq!(start[0]["mode"], "straight_rgba8");
    assert_eq!(start[0]["outcome"], "ok");

    let packs = named("pack.verify");
    assert_eq!(packs.len(), 2);
    assert_eq!(packs[0]["outcome"], "failed");
    assert_eq!(packs[0]["code"], "corrupt_pack");
    assert_eq!(packs[1]["outcome"], "ok");
    for pack in &packs {
        assert_eq!(pack["pack_id"], "base");
        assert_eq!(pack["byte_len"], base_pack().key.br_len);
    }

    let frames = named("render.frame");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["byte_len"], 816 * 120 * 4);
    assert_eq!(frames[0]["duration_bucket"], "lt_16ms");

    // Every event has ephemeral correlation and no regional or identity field.
    for event in &events {
        assert!(event["request_id"].is_string());
        assert!(event["op_id"].is_string());
        for absent in ["region", "tenant_id", "workspace_id", "doc_id", "actor_id"] {
            assert!(event.get(absent).is_none(), "{absent} leaked");
        }
        let allowed = [
            "timestamp_ms",
            "level",
            "event",
            "request_id",
            "op_id",
            "engine",
            "generation",
            "mode",
            "outcome",
            "pack_id",
            "byte_len",
            "code",
            "duration_bucket",
        ];
        for key in event.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
    }
}
