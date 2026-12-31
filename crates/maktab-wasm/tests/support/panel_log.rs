//! What side panels leave in the log file: that something was asked or changed, how it
//! went and how long it took. A test that uses this must be the only one in its binary,
//! since a callsite remembers the first subscriber it met.
#![allow(dead_code)]

use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};

static CLOCK: AtomicU64 = AtomicU64::new(0);

/// A clock on which everything takes a while.
pub fn step_ms() -> u64 {
    CLOCK.fetch_add(25, Ordering::Relaxed)
}

const FIELDS: [&str; 12] = [
    "timestamp_ms",
    "level",
    "event",
    "request_id",
    "op_id",
    "engine",
    "generation",
    "mode",
    "outcome",
    "byte_len",
    "code",
    "duration_bucket",
];

/// Run `work` and look at the whole log. None of the `secrets` may be in it. Gives the
/// events of the panels.
pub fn logged(engine: &str, secrets: &[&str], work: impl FnOnce()) -> Vec<Value> {
    let dir = tempfile::tempdir().expect("a folder");
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .expect("a log");
    tracing::subscriber::with_default(subscriber, work);

    let text: String = std::fs::read_dir(dir.path())
        .expect("the folder")
        .filter_map(Result::ok)
        .map(|entry| std::fs::read_to_string(entry.path()).expect("the log file"))
        .collect();
    for secret in secrets {
        assert!(!text.contains(secret), "`{secret}` is in the log");
    }
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("one event per line"))
        .filter(|event| {
            let name = event["event"].as_str().unwrap_or_default();
            name == "studio.ask" || name == "studio.edit"
        })
        .collect();
    for event in &events {
        for key in event.as_object().expect("an object").keys() {
            assert!(FIELDS.contains(&key.as_str()), "unexpected field {key}");
        }
        assert_eq!(event["engine"], engine);
        assert!(event["duration_bucket"].is_string());
        let is_ok = event["outcome"] == "ok";
        assert_eq!(event["code"].is_null(), is_ok, "{event}");
    }
    events
}

/// How many events of this name went this way.
pub fn count(events: &[Value], name: &str, outcome: &str) -> usize {
    events
        .iter()
        .filter(|event| event["event"] == name && event["outcome"] == outcome)
        .count()
}
