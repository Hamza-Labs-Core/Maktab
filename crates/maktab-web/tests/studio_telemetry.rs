//! What the side panels write to the log. This is the only test of its binary: a scoped
//! subscriber misses events whose callsites another test thread registered first.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/worker.rs");
}
use shared::*;

use maktab_protocol::web::studio::{StudioAsk, StudioEdit};
use maktab_web::studio::{Act, Effect, Place, StudioState};
use maktab_web::supervisor::StudioTopic;

const FILE: &str = "SECRET_RECIPIENTS_77.csv";
const PERSON: &str = "SECRET_PERSON_ريم";
const TYPED: &str = "SECRET_FIELD_VALUE_أبها";

#[test]
fn panels_log_counts_and_codes_and_never_what_is_in_them() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().into(),
    })
    .unwrap();
    let place = Place::default();
    let list = format!("Name,City\n{PERSON},Taif\n");
    tracing::subscriber::with_default(subscriber, || {
        let mut rig = Rig::ready();
        let mut state = StudioState::default();
        state.show(WebEngine::Nosos, &place);
        let effects = state.take_list(FILE, list.clone().into_bytes());
        let [Effect::List(tabs, bytes)] = effects.as_slice() else {
            panic!("the list is sent");
        };
        let ask = StudioAsk::Recipients {
            tabs: *tabs,
            len: 0,
        };
        let actions = rig.sup.studio_ask(ask, Some(Rc::clone(bytes))).unwrap();
        rig.run(actions);
        assert!(matches!(
            rig.studio.as_slice(),
            [HostAction::StudioFailed {
                topic: StudioTopic::Recipients,
                ..
            }]
        ));

        let mut rig = Rig::new(WebEngine::Wathaeq);
        let actions = rig.sup.start(DocSource::Blank { rtl: true });
        rig.run(actions);
        state.show(WebEngine::Wathaeq, &place);
        let effects = state.act(Act::Field(0), TYPED, &place);
        let [Effect::Ask(check)] = effects.as_slice() else {
            panic!("the worker is asked first");
        };
        let actions = rig.sup.studio_ask(check.clone(), None).unwrap();
        rig.run(actions);
        rig.edit(Command::Studio(StudioEdit::FieldText {
            field: 0,
            text: TYPED.to_owned(),
        }));
        rig.fault(Fault::WorkerError);
    });

    let entry = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let output = std::fs::read_to_string(entry.path()).unwrap();
    for secret in ["SECRET_", "ريم", "أبها", "Taif", ".csv", "SESSION-NONCE"] {
        assert!(!output.contains(secret), "{secret} is in the log");
    }
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let named = |name: &str, engine: &str| -> Vec<&serde_json::Value> {
        events
            .iter()
            .filter(|event| event["event"] == name && event["engine"] == engine)
            .collect()
    };
    let asked = named("studio.ask", "nosos");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["byte_len"], list.len());
    assert_eq!(named("studio.ask", "wathaeq").len(), 1);
    assert_eq!(named("studio.edit", "wathaeq").len(), 1);
    for event in events
        .iter()
        .filter(|event| matches!(event["event"].as_str(), Some("studio.ask" | "studio.edit")))
    {
        // The worker of these tests has no panels.
        assert_eq!(event["code"], "unsupported");
        assert!(event["outcome"].is_string());
    }
}
