//! Reading an earlier state of a document out of its head, going back to it with ordinary
//! changes, and finding the writes whose authors had not seen each other.

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::history::{self, Logged};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_collab::verify::{verify_intent_and_apply, VerifyRejection};
use maktab_protocol::collab::{
    ActionSource, Batch, Codec, Cut, Digest, EntityId, Intent, LocalOrigin, PeerId,
    COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use std::collections::BTreeMap;
use uuid::Uuid;

const CAPS: EngineCapabilities = EngineCapabilities {
    loro_enabled: true,
    yrs_enabled: false,
};
const DOC: DocumentId = DocumentId(Uuid::from_u128(0x5901));

fn entity(n: u128) -> EntityId {
    EntityId(Uuid::from_u128(0xE900_0000 + n))
}

fn config(peer: u64) -> EngineConfig {
    EngineConfig {
        doc_id: DOC,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer: PeerId(peer),
        manifest: Digest([0x11; 32]),
    }
}

fn open(peer: u64) -> Box<dyn CollabEngine> {
    open_engine(config(peer), CAPS).expect("open engine")
}

fn edit(engine: &mut dyn CollabEngine, peer: u64, intent: Intent) -> Batch {
    let origin = LocalOrigin {
        doc_id: DOC,
        account_id: ActorId(Uuid::from_u128(0xA9)),
        peer: PeerId(peer),
        action_group: Uuid::nil(),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    engine.transact(origin, intent).expect("edit")
}

fn node(id: u128, parent: Option<u128>, index: u32, kind: &str, attrs: &[(&str, &str)]) -> Intent {
    Intent::CreateNode {
        id: entity(id),
        parent: parent.map(entity),
        index: Some(index),
        node_kind: kind.to_owned(),
        attrs: attrs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn attr(id: u128, key: &str, value: Option<&str>) -> Intent {
    Intent::SetAttr {
        id: entity(id),
        key: key.to_owned(),
        value: value.map(str::to_owned),
    }
}

fn insert(id: u128, pos: u32, text: &str) -> Intent {
    Intent::TextInsert {
        target: entity(id),
        pos,
        text: text.to_owned(),
    }
}

/// Go back to `then` on top of everything in `engine`, as the room does it, and return what
/// somebody who receives the changes reads. The writer is new each time.
fn bring_back(engine: &mut dyn CollabEngine, peer: u64, then: &SemanticDoc) -> Option<SemanticDoc> {
    let head = engine.checkpoint(Cut::Full).expect("head");
    let batches = history::restore(config(peer), CAPS, &head, then).expect("restore")?;
    for batch in &batches {
        engine.import(&batch.raw).expect("import");
    }
    Some(engine.project().expect("project"))
}

#[test]
fn every_earlier_state_is_read_from_the_head_and_its_changes_are_undone_one_by_one() {
    let mut engine = open(10);
    let mut states = Vec::new();
    for intent in [
        node(1, None, 0, "paragraph", &[]),
        insert(1, 0, "عَقْد ١٢"),
        insert(1, 0, "Draft: "),
        attr(1, "align", Some("start")),
    ] {
        let batch = edit(engine.as_mut(), 10, intent);
        let vector = engine.stamp().vector;
        states.push((batch, vector, engine.project().unwrap()));
    }

    let head = engine.checkpoint(Cut::Full).unwrap();
    for (batch, vector, doc) in &states {
        let past = history::at(&head, vector).expect("past");
        let read = history::read(config(2), CAPS, &past).expect("read");
        assert!(history::same(&read, doc), "{:?}", batch.intent);
    }

    // Taking the last change out of the clocks gives the state before it, down to nothing.
    for pair in states.windows(2) {
        let before = history::without(&pair[1].1, &pair[1].0.raw).expect("without");
        assert!(history::same_vector(&before, &pair[0].1).unwrap());
        assert!(!history::same_vector(&before, &pair[1].1).unwrap());
    }
    let nothing = history::without(&states[0].1, &states[0].0.raw).unwrap();
    assert!(history::same_vector(&nothing, &[]).unwrap());
    // Only the last change can be taken out.
    assert!(history::without(&states[3].1, &states[0].0.raw).is_err());

    // A state this history does not reach is refused, and so is something else than clocks.
    let mut other = open(77);
    edit(other.as_mut(), 77, node(9, None, 0, "paragraph", &[]));
    assert!(history::at(&head, &other.stamp().vector).is_err());
    assert!(history::at(&head, &[0xFF; 9]).is_err());
}

#[test]
fn going_back_restores_places_attributes_text_and_formatting() {
    let mut engine = open(10);
    for intent in [
        node(1, None, 0, "section", &[("title", "One")]),
        node(2, Some(1), 0, "paragraph", &[("align", "start")]),
        node(3, Some(1), 1, "paragraph", &[]),
        node(4, None, 1, "section", &[]),
        node(5, Some(4), 0, "paragraph", &[]),
        insert(2, 0, "The first paragraph 😀 عَقْد"),
        insert(3, 0, "Second"),
        insert(5, 0, "Third"),
        Intent::TextMark {
            target: entity(2),
            start: 4,
            end: 9,
            key: "bold".to_owned(),
            value: "true".to_owned(),
        },
    ] {
        edit(engine.as_mut(), 10, intent);
    }
    let then = engine.project().unwrap();
    assert!(
        bring_back(engine.as_mut(), 900, &then).is_none(),
        "unchanged"
    );

    for intent in [
        // The parent goes and its child lives on elsewhere.
        Intent::MoveNode {
            id: entity(2),
            new_parent: Some(entity(4)),
            index: Some(0),
        },
        Intent::DeleteNode { id: entity(1) },
        node(6, None, 0, "table", &[("c:0:0", "=1+1")]),
        attr(2, "align", Some("end")),
        attr(2, "indent", Some("1")),
        Intent::TextDelete {
            target: entity(2),
            pos: 2,
            len: 8,
        },
        insert(2, 0, "New "),
        Intent::TextMark {
            target: entity(5),
            start: 0,
            end: 5,
            key: "italic".to_owned(),
            value: "true".to_owned(),
        },
        Intent::MoveNode {
            id: entity(5),
            new_parent: None,
            index: Some(0),
        },
    ] {
        edit(engine.as_mut(), 10, intent);
    }
    let changed = engine.project().unwrap();
    assert!(!history::same(&changed, &then));

    let back = bring_back(engine.as_mut(), 901, &then).expect("changes");
    assert!(history::same(&back, &then), "{back:#?}\n{then:#?}");
    assert!(bring_back(engine.as_mut(), 901, &then).is_none());
    // Nothing is lost by it: the state from before can be brought back as well.
    let again = bring_back(engine.as_mut(), 902, &changed).expect("changes");
    assert!(history::same(&again, &changed));
}

#[test]
fn a_large_difference_is_sent_in_pieces_that_fit_an_offer() {
    let mut engine = open(10);
    let empty = engine.project().unwrap();
    for id in 0..300 {
        edit(
            engine.as_mut(),
            10,
            node(id, None, id as u32, "paragraph", &[]),
        );
    }
    for part in 0..30 {
        edit(
            engine.as_mut(),
            10,
            insert(1, part * 3_000, &"ء".repeat(3_000)),
        );
    }
    let then = engine.project().unwrap();
    edit(
        engine.as_mut(),
        10,
        Intent::TextDelete {
            target: entity(1),
            pos: 0,
            len: 90_000,
        },
    );
    let away = bring_back(engine.as_mut(), 900, &empty).expect("changes");
    assert!(away.nodes.is_empty());

    let head = engine.checkpoint(Cut::Full).unwrap();
    let batches = history::restore(config(901), CAPS, &head, &then)
        .expect("restore")
        .expect("changes");
    assert!(batches.len() > 5, "{}", batches.len());
    let mut moved = 0;
    for batch in &batches {
        assert!(serde_json::to_vec(&batch.intent).unwrap().len() < 64 * 1024);
        // The room makes the same change in an engine that knows only the document, and takes
        // it if nothing else came out. The one here has written all the changes before it.
        let head = engine.checkpoint(Cut::Full).unwrap();
        let admit = |intent: &Intent| {
            verify_intent_and_apply(
                DOC,
                Codec::LoroV1,
                COLLAB_SCHEMA_VERSION,
                1,
                CAPS,
                &head,
                &head,
                PeerId(901),
                ActorId(Uuid::from_u128(0xA9)),
                DocumentRole::Editor,
                &batch.base,
                intent,
                &batch.raw,
            )
            .map(|_| ())
        };
        assert_eq!(admit(&batch.intent), Ok(()));
        // The same text put together in another order is still another change.
        let mut other = batch.intent.clone();
        let Intent::Compound(steps) = &mut other else {
            panic!("one change of several steps");
        };
        let mut places = steps.iter_mut().filter_map(|step| match step {
            Intent::TextInsert { pos, .. } => Some(pos),
            _ => None,
        });
        if let (Some(first), Some(second)) = (places.next(), places.next()) {
            *second = *first;
            moved += 1;
            assert_eq!(admit(&other), Err(VerifyRejection::IntentMismatch));
        }
        engine.import(&batch.raw).expect("import");
    }
    assert!(moved > 1, "the text takes several changes");
    assert!(history::same(&engine.project().unwrap(), &then));
}

#[test]
fn only_writes_that_did_not_know_of_each_other_clash() {
    let (mut alice, mut bob) = (open(10), open(20));
    let first = edit(
        alice.as_mut(),
        10,
        node(1, None, 0, "table", &[("c:0:0", "1")]),
    );
    bob.import(&first.raw).unwrap();

    // Both write the same cell and the same width at the same time, and Bob another cell.
    let mine = edit(
        alice.as_mut(),
        10,
        Intent::Compound(vec![
            attr(1, "c:0:0", Some("=1")),
            attr(1, "c:0:0", Some("=2")),
            attr(1, "width", Some("10")),
        ]),
    );
    let theirs = edit(
        bob.as_mut(),
        20,
        Intent::Compound(vec![
            attr(1, "c:0:0", Some("=3")),
            attr(1, "width", Some("20")),
        ]),
    );
    let apart = edit(bob.as_mut(), 20, attr(1, "c:1:0", Some("x")));
    // Bob sees Alice's change and only then writes again.
    bob.import(&mine.raw).unwrap();
    let after = edit(bob.as_mut(), 20, attr(1, "c:0:0", None));

    assert_eq!(
        history::writes(&mine.intent)[&(entity(1), "c:0:0".to_owned())].as_deref(),
        Some("=2")
    );
    let batches = [&first, &mine, &theirs, &apart, &after];
    let log: Vec<Logged<'_>> = batches
        .iter()
        .zip(1..)
        .map(|(batch, rev)| Logged {
            rev,
            base: &batch.base.vector,
            intent: &batch.intent,
            raw: &batch.raw,
        })
        .collect();
    let cells = |key: &str| key.starts_with("c:");
    let found = history::clashes(&log, 0, cells).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0].rev, found[0].target), (3, entity(1)));
    assert_eq!(found[0].key, "c:0:0");
    assert_eq!(found[0].mine.as_deref(), Some("=3"));
    // What was reported once is not reported again.
    assert!(history::clashes(&log, 3, cells).unwrap().is_empty());
    assert_eq!(history::clashes(&log, 0, |_| true).unwrap().len(), 2);
}

#[test]
fn the_last_writer_of_a_cell_is_known_also_when_it_reads_the_same() {
    let (mut alice, mut bob) = (open(10), open(20));
    let first = edit(
        alice.as_mut(),
        10,
        node(1, None, 0, "table", &[("c:0:0", "1")]),
    );
    bob.import(&first.raw).unwrap();
    let writer = |engine: &mut dyn CollabEngine, id: u128, key: &str| {
        let head = engine.checkpoint(Cut::Full).unwrap();
        history::last_writer(&head, entity(id), key).unwrap()
    };
    assert_eq!(writer(alice.as_mut(), 1, "c:0:0"), Some(PeerId(10)));
    assert_eq!(writer(alice.as_mut(), 1, "c:9:9"), None);
    assert_eq!(writer(alice.as_mut(), 2, "c:0:0"), None);

    // Bob writes another value and then the same one again.
    for value in ["2", "1"] {
        let batch = edit(bob.as_mut(), 20, attr(1, "c:0:0", Some(value)));
        alice.import(&batch.raw).unwrap();
    }
    assert_eq!(writer(alice.as_mut(), 1, "c:0:0"), Some(PeerId(20)));

    // Somebody who knows of nothing writes, and loses. The one who won is still the last.
    let mut carol = open(30);
    carol.import(&first.raw).unwrap();
    let lost = edit(carol.as_mut(), 30, attr(1, "c:0:0", Some("3")));
    alice.import(&lost.raw).unwrap();
    assert_eq!(writer(alice.as_mut(), 1, "c:0:0"), Some(PeerId(20)));

    // Whoever empties it is a writer too.
    edit(alice.as_mut(), 10, attr(1, "c:0:0", None));
    assert_eq!(writer(alice.as_mut(), 1, "c:0:0"), Some(PeerId(10)));
}

#[test]
fn the_very_operation_that_a_cell_has_its_value_from_is_found() {
    let (mut alice, mut bob) = (open(10), open(20));
    let first = edit(
        alice.as_mut(),
        10,
        node(1, None, 0, "table", &[("c:0:0", "1")]),
    );
    bob.import(&first.raw).unwrap();
    let write = |engine: &mut dyn CollabEngine, id: u128, key: &str| {
        let head = engine.checkpoint(Cut::Full).unwrap();
        history::last_write(&head, entity(id), key).unwrap()
    };
    assert_eq!(write(bob.as_mut(), 1, "c:9:9"), None);
    assert_eq!(write(bob.as_mut(), 2, "c:0:0"), None);

    // The same value, also one that was emptied, and what is written elsewhere says nothing.
    let clock =
        |engine: &dyn CollabEngine| history::clock_in(&engine.stamp().vector, PeerId(20)).unwrap();
    assert_eq!(clock(bob.as_ref()), 0);
    let mut last = None;
    for (n, value) in [Some("2"), Some("1"), None].into_iter().enumerate() {
        let from = clock(bob.as_ref());
        edit(bob.as_mut(), 20, attr(1, "c:0:0", value));
        let end = clock(bob.as_ref());
        last = write(bob.as_mut(), 1, "c:0:0");
        let (peer, counter) = last.unwrap();
        assert!(peer == PeerId(20) && (from..end).contains(&counter));
        edit(bob.as_mut(), 20, attr(1, "c:1:0", Some(&n.to_string())));
        assert_eq!(write(bob.as_mut(), 1, "c:0:0"), last);
    }

    // It is found behind much else of the same writer.
    let before = clock(bob.as_ref());
    for part in 0..3 {
        let much = (0..400).map(|n| attr(1, "c:1:0", Some(&format!("{part}-{n}"))));
        edit(bob.as_mut(), 20, Intent::Compound(much.collect()));
    }
    assert!(clock(bob.as_ref()) >= before + 1200);
    assert_eq!(write(bob.as_mut(), 1, "c:0:0"), last);
}
