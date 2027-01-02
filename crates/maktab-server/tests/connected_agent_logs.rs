//! Keep this test alone in its integration binary. Tracing caches callsite interest
//! process-wide, and other connected-agent tests use the same callsites without a subscriber.
#![cfg(not(target_arch = "wasm32"))]

#[path = "support/agent_host.rs"]
#[allow(dead_code)] // Only a subset of the shared agent fixture is needed here.
mod agent_host;

use agent_host::{
    mcp, rest, take_turns, tool_result, tools_call, World, COLLEAGUE, DOC, OWNER, PRIVATE, SCOPE,
};
use maktab_crypto::{base64url_encode, sha256};
use maktab_protocol::agents::{hex, AgentGrantMode::Edit, AgentTool};
use maktab_server::agents::grants::GrantChange;
use serde_json::json;
use std::{
    fmt::{self, Write as _},
    sync::{Arc, Mutex},
};
use tracing::{
    field::{Field, Visit},
    span::{Attributes, Id, Record},
    Event, Metadata, Subscriber,
};

/// Everything a program could write to a log, with nothing filtered out.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<String>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        write!(self.0, " {}={value:?}", field.name()).unwrap();
    }
}

impl Subscriber for Log {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        span.record(&mut Fields(&mut self.0.lock().unwrap()));
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut Fields(&mut self.0.lock().unwrap()));
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut text = self.0.lock().unwrap();
        write!(text, "\n{}", event.metadata().name()).unwrap();
        event.record(&mut Fields(&mut text));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[test]
fn logs_and_errors_never_have_keys_or_words() {
    let log = Log::default();
    tracing::subscriber::set_global_default(log.clone()).expect("install agent log capture");
    let words = [
        "SECRET_LINE",
        "SECRET_TITLE",
        "SECRET_COMMENT",
        "SECRET_QUERY",
    ];
    let (keys, answers) = {
        let mut answers = String::new();
        let world = World::with_lines(&["SECRET_LINE".to_owned(), "two".to_owned()]);
        let first = world.connect(OWNER, Edit);
        let second = world.connect(COLLEAGUE, Edit);
        for tool in AgentTool::ALL {
            let mut arguments = world.example(*tool, DOC);
            for (name, word) in [("title", 1), ("body", 2), ("query", 3)] {
                if arguments.get(name).is_some() {
                    arguments[name] = json!(words[word]);
                }
            }
            assert_eq!(
                rest(&world, &first.key, *tool, arguments.clone()).0.status / 100,
                2
            );
            // Wrong arguments, a wrong document and a wrong key.
            for (key, wrong) in [
                (
                    &first.key,
                    json!({ "document_id": DOC, "SECRET_QUERY": first.key }),
                ),
                (&first.key, world.example(*tool, PRIVATE)),
                (&format!("{}x", first.key), arguments),
            ] {
                let answer = mcp(&world, key, &tools_call(tool.as_str(), &wrong));
                if answer.0.status != 200 || tool_result(&answer).1 {
                    answers.push_str(std::str::from_utf8(&answer.1).unwrap());
                }
                world.clock.advance(4);
            }
        }
        take_turns(&world, [&first, &second], 21);
        let service = &world.service;
        service
            .change_grant(SCOPE, OWNER, first.id, GrantChange::Revoke)
            .unwrap();
        ([first.key, second.key], answers)
    };
    let log = log.0.lock().unwrap().clone();
    for name in [
        "agent.grant.create",
        "agent.grant.revoke",
        "agent.mcp.call",
        "agent.rest.call",
        "agent.undo",
        "agent.loop.pause",
    ] {
        assert!(log.contains(&format!("\n{name} ")), "{name}");
    }
    assert!(log.contains("tool=\"apply_change\""));
    assert!(log.contains("outcome=\"unauthorized\"") && log.contains("outcome=\"ok\""));
    for text in [&log, &answers] {
        assert!(!text.is_empty());
        for word in words {
            assert!(!text.contains(word), "private content in log or error");
        }
        assert!(!text.contains("mka_") && !text.contains("Research helper"));
        for key in &keys {
            assert!(!text.contains(&key[60..]));
            let digest = sha256(key.as_bytes());
            assert!(!text.contains(&hex(&digest)) && !text.contains(&base64url_encode(&digest)));
        }
    }
}
