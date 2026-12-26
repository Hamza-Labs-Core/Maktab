//! RFC 8785 subset. The schema uses only ASCII keys, enums, UUIDs, booleans,
//! nulls and safe integers. Sorting explicitly also works with preserve_order enabled.
use super::*;
pub(crate) fn canonical(value: &impl serde::Serialize) -> Vec<u8> {
    let mut json = serde_json::to_value(value).expect("fixed evidence schema");
    json.sort_all_objects();
    serde_json::to_vec(&json).expect("serializable JSON")
}
fn digest(previous: Hash, body: &Body) -> Hash {
    sha256_slices(&[b"sign-event-v1", &previous, &canonical(body)]).0
}
pub(crate) fn append(events: &mut Vec<Event>, body: Body) {
    let previous = anchor(events).digest;
    events.push(Event {
        previous,
        digest: digest(previous, &body),
        body,
    });
}
pub fn anchor(events: &[Event]) -> Anchor {
    Anchor {
        seq: events.len() as u64,
        digest: events.last().map_or([0; 32], |e| e.digest),
    }
}
/// Supply an independently retained checkpoint. Recomputing it from untrusted
/// records would allow a valid prefix to pass for a complete log.
pub fn verify(events: &[Event], expected: Anchor) -> bool {
    let mut prev = [0; 32];
    let mut at = 0;
    for (i, e) in events.iter().enumerate() {
        if e.body.scope != events[0].body.scope
            || e.body.seq != i as u64 + 1
            || e.body.at < at
            || e.body.at > MAX_TIME
            || e.previous != prev
            || digest(prev, &e.body) != e.digest
        {
            return false;
        }
        prev = e.digest;
        at = e.body.at;
    }
    anchor(events) == expected
}
