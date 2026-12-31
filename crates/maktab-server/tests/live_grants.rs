//! What a live policy gives somebody, and what the audit log calls a document.

#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::{sharing::ShareRole, ActorId};
use maktab_server::drive::pg::live::{audit_name, granted};
use serde_json::{json, Value};
use uuid::Uuid;

const NOW: u64 = 1_000;

#[test]
fn the_highest_of_all_that_was_given_counts() {
    let alice = Uuid::from_u128(1);
    let links = json!({
        "write":{"rank":3,"expires":2_000},
        "read":{"rank":1,"expires":9_000},
        "over":{"rank":3,"expires":NOW},
    });
    let gives = |direct: Value, joined: Value| {
        let policy = json!({
            "direct":{alice.to_string():direct}, "joined":{alice.to_string():joined},
            "links":links
        });
        granted(&policy, ActorId(alice), NOW)
    };
    let viewer = json!({"rank":1,"expires":5_000});
    let none = Value::Null;
    assert_eq!(gives(none.clone(), none.clone()), None);
    let named = gives(viewer.clone(), none.clone());
    assert_eq!(named, Some((ShareRole::Viewer, 5_000)));
    // A link lifts them. When it is gone or over, what they had before is still there.
    let lifted = gives(viewer.clone(), json!(["write"]));
    assert_eq!(lifted, Some((ShareRole::Editor, 5_000)));
    for joined in [json!([]), json!(["gone"]), json!(["over"]), json!([7])] {
        assert_eq!(gives(viewer.clone(), joined), named);
    }
    // And a link never takes away what was given by name.
    let commenter = json!({"rank":2,"expires":5_000});
    assert_eq!(
        gives(commenter, json!(["read"])),
        Some((ShareRole::Commenter, 9_000))
    );
    assert_eq!(
        gives(none.clone(), json!(["read", "write"])),
        Some((ShareRole::Editor, 9_000))
    );
    for wrong in [
        json!({"rank":4,"expires":5_000}),
        json!({"rank":0,"expires":5_000}),
        json!({"rank":3}),
        json!({"rank":3,"expires":NOW}),
        json!({"rank":"3","expires":5_000}),
    ] {
        assert_eq!(gives(wrong, none.clone()), None);
    }
    assert_eq!(granted(&json!({}), ActorId(alice), NOW), None);
}

/// The same name as in the live service, so that one search finds a document in both logs.
#[test]
fn a_document_has_a_hashed_name_in_the_log() {
    let id = Uuid::parse_str("af81117a-bc7c-411e-b777-12f9af801171").unwrap();
    assert_eq!(
        audit_name(id).to_string(),
        "174fbd0a-2cc9-fc0b-efbe-048b167dd94d"
    );
}
