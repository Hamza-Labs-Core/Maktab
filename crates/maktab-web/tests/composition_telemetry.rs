//! Input telemetry. This is the only test of its binary: a scoped subscriber misses
//! events whose callsites another test thread registered first.
#![cfg(not(target_arch = "wasm32"))]

use maktab_web::overlay::{Outcome, Reconciler};

const SENTINEL: &str = "TOP_SECRET_DOCUMENT_BODY_VAULT_KEY_XYZ";

#[test]
fn input_events_carry_an_outcome_and_a_direction_and_no_text() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        let base = format!("\u{633}\u{631}\u{64A} {SENTINEL}");
        let composed = format!("{base} {SENTINEL}\u{650}");
        let mut reconciler = Reconciler::new();
        // Committed, right to left.
        reconciler.start(&base, 1);
        assert!(matches!(
            reconciler.end(&composed, &base, 1, true),
            Outcome::Commit { .. }
        ));
        // Cancelled, left to right.
        reconciler.start(&base, 1);
        assert_eq!(reconciler.end(&base, &base, 1, false), Outcome::Ignore);
        // The text changed underneath.
        reconciler.start(&base, 1);
        assert!(matches!(
            reconciler.end(&composed, SENTINEL, 2, true),
            Outcome::Conflict { .. }
        ));
        // The two text fields belong to the text events only, with the values they
        // emit. Anywhere else, and with any other value, they are dropped.
        tracing::info!(name: "worker.start", direction = "rtl", op_kind = "replace", outcome = "ok");
        tracing::info!(name: "ime.commit", direction = "up", op_kind = "undo", outcome = "ok");
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    assert!(!output.contains(SENTINEL));
    assert!(!output.contains("\u{633}\u{631}\u{64A}"));
    assert!(!output.contains('\u{650}'));
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 5);
    for stray in &events[3..] {
        assert!(stray.get("direction").is_none() && stray.get("op_kind").is_none());
    }
    let events = &events[..3];
    let seen: Vec<(&str, &str, &str)> = events
        .iter()
        .map(|event| {
            (
                event["event"].as_str().unwrap(),
                event["outcome"].as_str().unwrap(),
                event["direction"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("ime.commit", "ok", "rtl"),
            ("ime.commit", "cancelled", "ltr"),
            ("ime.conflict", "failed", "rtl"),
        ]
    );
    assert_eq!(events[2]["code"], "conflict");
    for event in events {
        assert_eq!(event["op_kind"], "replace");
        let allowed = [
            "timestamp_ms",
            "level",
            "event",
            "op_kind",
            "direction",
            "outcome",
            "code",
        ];
        for key in event.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected field {key}");
        }
    }
}
