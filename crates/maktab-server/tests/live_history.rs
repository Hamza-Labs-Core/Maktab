//! Earlier revisions of a live room: reading one, going back to one, and finding the cells
//! that two people wrote without knowing of each other.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::identity::mint_op_id;
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_collab::verify::stamp_clocks;
use maktab_crypto::OsRandom;
use maktab_protocol::collab::{
    ActionSource, Batch, Codec, Cut, Digest, EffectSet, EntityId, FrameBody, HelloPayload, Intent,
    LocalOrigin, OfferMetadata, PeerId, WireErrorCode, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, OperationId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    upload_and_verify_checkpoint, AuthSessionRef, AuthenticatedSession, CheckpointCutKind,
    CompactionConfig, InMemoryCheckpointBlobStore, InMemoryRoomWalStore, RoomActor, RoomCipherKey,
    RoomOutbound, RoomPolicyGuard, RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard, WalFault,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type Actor = RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, Patience>;

/// Lets this many changes through, and refuses the next ones.
struct Patience(Arc<AtomicUsize>);
impl RoomPolicyGuard for Patience {
    fn policy_rev(&self, scope: RoomScope) -> u64 {
        TestRoomPolicyGuard::permissive().policy_rev(scope)
    }
    fn check_footprint(
        &self,
        _: RoomScope,
        _: ActorId,
        _: DocumentRole,
        _: u64,
        _: &SemanticDoc,
        _: &SemanticDoc,
        _: &EffectSet,
        _: &BTreeSet<EntityId>,
    ) -> Result<(), WireErrorCode> {
        let left = self.0.load(Ordering::Relaxed);
        let less = left.checked_sub(1).ok_or(WireErrorCode::Protected)?;
        self.0.store(less, Ordering::Relaxed);
        Ok(())
    }
}

const CAPS: EngineCapabilities = EngineCapabilities {
    loro_enabled: true,
    yrs_enabled: false,
};
const MANIFEST: Digest = Digest([0x77; 32]);
const SCOPE: RoomScope = RoomScope {
    tenant_id: TenantId(Uuid::from_u128(0x5101)),
    workspace_id: WorkspaceId(Uuid::from_u128(0x5201)),
    doc_id: DocumentId(Uuid::from_u128(0x5301)),
    region: HomeRegion::MeKsa,
};
const TABLE: EntityId = EntityId(Uuid::from_u128(0xE1));
const TEXT: EntityId = EntityId(Uuid::from_u128(0xE2));

fn open(peer: u64) -> Box<dyn CollabEngine> {
    open_engine(
        EngineConfig {
            doc_id: SCOPE.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(peer),
            manifest: MANIFEST,
        },
        CAPS,
    )
    .unwrap()
}

fn room() -> Actor {
    guarded(&Arc::new(AtomicUsize::new(usize::MAX)))
}

fn guarded(left: &Arc<AtomicUsize>) -> Actor {
    let key = RoomCipherKey::new(SCOPE.region, KeyId(Uuid::from_u128(0xD5)), [0xA5; 32]);
    let blobs = InMemoryCheckpointBlobStore::new();
    let id = Uuid::from_u128(0x8001);
    let record = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        SCOPE,
        id,
        0,
        &open(1).checkpoint(Cut::Full).unwrap(),
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(50_000);
    let row = RoomRow {
        scope: SCOPE,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        head_lsn: 0,
        floor_lsn: 0,
        checkpoint_id: Some(id),
        prev_checkpoint_id: None,
        manifest_digest: MANIFEST,
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        policy_rev: 1,
        writer_fence: 0,
        lease_owner: None,
        lease_until_ms: None,
        restore_fenced: false,
        is_vault: false,
        trashed: false,
    };
    wal.create_room(row, record).unwrap();
    RoomActor::open(
        SCOPE,
        Uuid::from_u128(0x9101),
        wal,
        blobs,
        Patience(left.clone()),
        key,
        CAPS,
    )
    .unwrap()
}

/// A connection of the person with this number. The peer matters only to somebody who writes
/// with an engine of their own; what the server writes for them gets a new one.
fn session(id: u128, person: u128, peer: u64, role: DocumentRole) -> AuthenticatedSession {
    AuthenticatedSession {
        session_id: Uuid::from_u128(0x6000 + id),
        scope: SCOPE,
        request_region: SCOPE.region,
        actor_id: ActorId(Uuid::from_u128(person)),
        role,
        bound_peer: PeerId(peer),
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0000 + id)),
        tile_only: false,
        revoked: false,
    }
}

struct Writer {
    engine: Box<dyn CollabEngine>,
    session: AuthenticatedSession,
    sent: u64,
}

impl Writer {
    fn join(room: &mut Actor, person: u128, peer: u64) -> Self {
        Self::visit(room, person, person, peer)
    }

    /// As `join`, for somebody who can be here more than once.
    fn visit(room: &mut Actor, id: u128, person: u128, peer: u64) -> Self {
        let session = session(id, person, peer, DocumentRole::Editor);
        let hello = HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: session.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        };
        room.handle_hello(session.clone(), 1, &hello);
        Self {
            engine: open(peer),
            session,
            sent: 0,
        }
    }

    fn write(&mut self, intent: Intent) -> Batch {
        let origin = LocalOrigin {
            doc_id: SCOPE.doc_id,
            account_id: self.session.actor_id,
            peer: self.session.bound_peer,
            action_group: Uuid::from_u128(1),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        self.engine.transact(origin, intent).unwrap()
    }

    fn offer(
        &mut self,
        room: &mut Actor,
        batch: &Batch,
        intent: &serde_json::Value,
    ) -> Vec<RoomOutbound> {
        self.offer_as(room, batch, serde_json::to_vec(intent).unwrap())
    }

    /// As `offer`, with the very bytes of the intent.
    fn offer_as(&mut self, room: &mut Actor, batch: &Batch, intent: Vec<u8>) -> Vec<RoomOutbound> {
        self.sent += 1;
        let offer = OfferMetadata::from_parts(
            batch.op_id,
            batch.peer,
            batch.base.clone(),
            intent,
            batch.raw.len(),
            Digest(maktab_crypto::sha256(&batch.raw)),
            1,
        )
        .unwrap();
        room.handle_client_offer(
            self.session.session_id,
            &offer,
            &batch.raw,
            self.sent,
            &OsRandom,
        )
    }

    fn send(&mut self, room: &mut Actor, batch: &Batch) -> u64 {
        let answers = self.offer(room, batch, &serde_json::to_value(&batch.intent).unwrap());
        answers
            .iter()
            .find_map(|answer| match answer {
                RoomOutbound::Control(FrameBody::Ack(ack)) => Some(ack.lsn),
                _ => None,
            })
            .unwrap_or_else(|| panic!("not accepted: {answers:?}"))
    }

    fn put(&mut self, room: &mut Actor, intent: Intent) -> u64 {
        let batch = self.write(intent);
        self.send(room, &batch)
    }
}

/// How many operations of a writer the document has.
fn clock(engine: &dyn CollabEngine, peer: u64) -> u64 {
    stamp_clocks(&engine.stamp()).unwrap()[&peer]
}

fn node(id: EntityId, index: u32, kind: &str) -> Intent {
    Intent::CreateNode {
        id,
        parent: None,
        index: Some(index),
        node_kind: kind.to_owned(),
        attrs: BTreeMap::new(),
    }
}

fn insert(text: &str) -> Intent {
    Intent::TextInsert {
        target: TEXT,
        pos: 0,
        text: text.to_owned(),
    }
}

fn cell(key: &str, value: &str) -> Intent {
    Intent::SetAttr {
        id: TABLE,
        key: key.to_owned(),
        value: Some(value.to_owned()),
    }
}

fn cells(key: &str) -> bool {
    key.starts_with("c:")
}

fn value<'a>(doc: &'a SemanticDoc, key: &str) -> Option<&'a str> {
    doc.nodes[&TABLE].attrs.get(key).map(String::as_str)
}

#[test]
fn an_earlier_revision_is_read_and_brought_back_in_the_name_of_who_asked() {
    let mut room = room();
    let mut alice = Writer::join(&mut room, 11, 101);
    let mut states = vec![room.project().unwrap()];
    for intent in [
        node(TEXT, 0, "paragraph"),
        insert("عقد"),
        insert("Draft: "),
        node(TABLE, 1, "table"),
        cell("c:0:0", "=1+1"),
    ] {
        alice.put(&mut room, intent);
        states.push(room.project().unwrap());
    }
    let head = states.len() as u64 - 1;
    let read_all = |room: &mut Actor| {
        for (rev, state) in (0..).zip(&states) {
            assert_eq!(room.past(rev).unwrap().nodes, state.nodes, "{rev}");
        }
        let text = room.past(2).unwrap().plain_text(TEXT);
        assert_eq!(text.as_deref(), Some("عقد"));
    };
    read_all(&mut room);
    assert_eq!(room.past(head + 1), Err(WireErrorCode::InvalidFrame));

    // What is there already is not written again.
    let op = |n: u128| OperationId(Uuid::from_u128(0x0B00 + n));
    let bob = || session(90, 12, 0, DocumentRole::Editor);
    let same = room.past(head).unwrap();
    assert_eq!(room.bring_back(bob(), op(1), &same, &OsRandom), Ok(None));
    assert_eq!(room.receipt(op(1)), Ok(None));

    let then = room.past(2).unwrap();
    let rev = room
        .bring_back(bob(), op(2), &then, &OsRandom)
        .unwrap()
        .unwrap();
    assert!(rev > head);
    assert_eq!(room.project().unwrap().nodes, then.nodes);
    assert_eq!(
        room.project().unwrap().plain_text(TEXT).as_deref(),
        Some("عقد")
    );
    let bob_id = ActorId(Uuid::from_u128(12));
    assert_eq!(room.receipt(op(2)), Ok(Some((bob_id, rev))));
    // Going back is a change like any other: Alice hears of it and goes on writing.
    let heard = room.drain_subscriber(alice.session.session_id);
    assert!(!heard.is_empty());
    alice.put(&mut room, insert("Again "));

    // Nothing before it is lost, and a new checkpoint does not change that.
    read_all(&mut room);
    room.compact_full(&OsRandom, CompactionConfig::default())
        .unwrap();
    read_all(&mut room);
    let last = states.last().unwrap();
    room.bring_back(bob(), op(3), last, &OsRandom)
        .unwrap()
        .unwrap();
    assert_eq!(room.project().unwrap().nodes, last.nodes);
}

#[test]
fn a_large_version_comes_back_whole_or_not_at_all() {
    const PART: usize = 30_000;
    let left = Arc::new(AtomicUsize::new(usize::MAX));
    let mut room = guarded(&left);
    let mut alice = Writer::join(&mut room, 11, 101);
    alice.put(&mut room, node(TEXT, 0, "paragraph"));
    for _ in 0..3 {
        alice.put(&mut room, insert(&"x".repeat(PART)));
    }
    let gone = Intent::TextDelete {
        target: TEXT,
        pos: 0,
        len: 3 * PART as u32,
    };
    let head = alice.put(&mut room, gone);
    let then = room.past(head - 1).unwrap();
    let text = |room: &mut Actor| {
        let text = room.project().unwrap().plain_text(TEXT);
        text.unwrap_or_default().len()
    };
    let heard = |room: &mut Actor| {
        let heard = room.drain_subscriber(alice.session.session_id);
        let pairs = heard.iter();
        pairs
            .filter(|word| matches!(word, RoomOutbound::CommittedPair { .. }))
            .count()
    };
    heard(&mut room);
    let bob = || session(90, 12, 0, DocumentRole::Editor);
    let op = OperationId(Uuid::from_u128(0x0E01));

    // Refused at the second change, and not written at all. Neither time is the first one
    // there: not in the document, not in the log, and nobody was told.
    for refused in [true, false] {
        let expected = if refused {
            left.store(1, Ordering::Relaxed);
            WireErrorCode::Protected
        } else {
            room.wal().set_fault(Some(WalFault::FailBeforeCommit));
            WireErrorCode::Unavailable
        };
        let made = room.bring_back(bob(), op, &then, &OsRandom);
        assert_eq!(made, Err(expected));
        left.store(usize::MAX, Ordering::Relaxed);
        assert_eq!(room.room().head_lsn, head);
        let stored = room.wal().load_room(SCOPE).unwrap().unwrap();
        assert_eq!(stored.head_lsn, head);
        assert_eq!(room.receipt(op), Ok(None));
        assert_eq!((text(&mut room), heard(&mut room)), (0, 0));
    }

    // Written, and only the answer of the log is lost. Then it is done, and once.
    let lost = WalFault::FailAfterCommitBeforeAck;
    room.wal().set_fault(Some(lost));
    let made = room.bring_back(bob(), op, &then, &OsRandom);
    let rev = made.unwrap().unwrap();
    assert!(rev > head + 1, "it takes more than one change");
    assert_eq!(
        room.receipt(op),
        Ok(Some((ActorId(Uuid::from_u128(12)), rev)))
    );
    assert_eq!(room.room().head_lsn, rev);
    let changes = usize::try_from(rev - head).unwrap();
    assert_eq!((text(&mut room), heard(&mut room)), (3 * PART, changes));
    // The log and the document agree, so the next change is on top of it.
    alice.put(&mut room, insert("y"));
    assert_eq!(text(&mut room), 3 * PART + 1);
    let again = room.past(rev).unwrap();
    assert_eq!(again.plain_text(TEXT), then.plain_text(TEXT));
}

#[test]
fn a_viewer_brings_nothing_back() {
    let mut room = room();
    let mut alice = Writer::join(&mut room, 11, 101);
    alice.put(&mut room, node(TABLE, 0, "table"));
    let empty = room.past(0).unwrap();
    let viewer = session(91, 13, 0, DocumentRole::Viewer);
    let op = OperationId(Uuid::from_u128(0x0C01));
    assert!(room
        .bring_back(viewer.clone(), op, &empty, &OsRandom)
        .is_err());
    let at = (TABLE, "c:0:0");
    assert!(room
        .write_attribute(viewer, op, PeerId(301), at, Some("1"), &OsRandom)
        .is_err());
    assert_eq!(room.past(2), Err(WireErrorCode::InvalidFrame));
    assert_eq!(room.receipt(op), Ok(None));
}

#[test]
fn an_emptied_cell_of_an_older_writer_is_reported_if_it_lost() {
    for cleared_first in [true, false] {
        let mut room = room();
        let mut alice = Writer::join(&mut room, 11, 101);
        let mut bob = Writer::join(&mut room, 12, 102);
        let table = alice.write(node(TABLE, 0, "table"));
        alice.send(&mut room, &table);
        let one = alice.write(cell("c:0:0", "=2"));
        let known = alice.send(&mut room, &one);
        for batch in [&table, &one] {
            bob.engine.import(&batch.raw).unwrap();
        }

        // At the same time, and the higher number stands.
        let emptied = alice.write(Intent::SetAttr {
            id: TABLE,
            key: "c:0:0".to_owned(),
            value: None,
        });
        let other = bob.write(cell("c:0:0", "=1"));
        let rev = if cleared_first {
            alice.send(&mut room, &emptied);
            bob.send(&mut room, &other)
        } else {
            bob.send(&mut room, &other);
            alice.send(&mut room, &emptied)
        };
        let doc = room.project().unwrap();
        assert_eq!(value(&doc, "c:0:0"), Some("=1"));
        let found = room.cell_conflicts(known, cells).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].rev, found[0].lost.as_str()), (rev, ""));
        assert_eq!(found[0].kept.as_deref(), Some("=1"));
        assert_eq!(found[0].won, cleared_first);
    }
}

/// A room where Bob (11) wrote `=2` into a cell and dismissed it, and what puts that right.
struct Dismissed {
    room: Actor,
    alice: Writer,
    /// The writer of the correction, which is here as `person`.
    right: Writer,
    correction: Batch,
    /// The first operation of what was dismissed and the one after its last, by writer 101.
    span: (u64, u64),
    rev: u64,
}

fn dismissed(person: u128) -> Dismissed {
    let mut room = room();
    let mut bob = Writer::join(&mut room, 11, 101);
    let mut alice = Writer::join(&mut room, 12, 2);
    // Of two changes with the same clock the one of writer 3 would stand.
    let mut right = Writer::visit(&mut room, 31, person, 3);
    // The web editor numbers its changes by the operation that they begin with.
    let named = |mut batch: Batch, from: u64| {
        batch.op_id = mint_op_id(SCOPE.doc_id, PeerId(101), from);
        batch
    };
    let table = named(bob.write(node(TABLE, 0, "table")), 0);
    bob.send(&mut room, &table);
    let start = clock(bob.engine.as_ref(), 101);
    let two = named(bob.write(cell("c:0:0", "=2")), start);
    let rev = bob.send(&mut room, &two);
    let span = (start, clock(bob.engine.as_ref(), 101));
    for batch in [&table, &two] {
        alice.engine.import(&batch.raw).unwrap();
        right.engine.import(&batch.raw).unwrap();
    }
    let correction = right.write(cell("c:0:0", "=1"));
    Dismissed {
        room,
        alice,
        right,
        correction,
        span,
        rev,
    }
}

/// Nothing of the log is left. The document keeps its history, and the log its receipts.
fn cut_log(room: &mut Actor) {
    let all = CompactionConfig {
        prune_covered_hot_rows: true,
        ..CompactionConfig::default()
    };
    // The first one still keeps what came after the checkpoint before it.
    for _ in 0..2 {
        room.compact_full(&OsRandom, all).unwrap();
    }
}

/// The intent of a correction with this in it, as the web editor writes it.
fn mending(batch: &Batch, mends: serde_json::Value) -> Vec<u8> {
    let mut intent = serde_json::to_vec(&batch.intent).unwrap();
    assert_eq!(intent.pop(), Some(b'}'));
    intent.extend_from_slice(format!(",\"mends\":{mends}}}").as_bytes());
    intent
}

fn acked(answers: &[RoomOutbound]) -> Option<u64> {
    answers.iter().find_map(|answer| match answer {
        RoomOutbound::Control(FrameBody::Ack(ack)) => Some(ack.lsn),
        _ => None,
    })
}

/// Nobody gets it, and its writer reads what is there and sees whether it is still needed.
fn assert_outrun(answers: &[RoomOutbound], batch: &Batch) {
    assert!(
        answers.iter().any(|answer| matches!(
            answer,
            RoomOutbound::Control(FrameBody::Error(error))
                if error.code == WireErrorCode::Protected
                    && error.retryable
                    && error.op_id == Some(batch.op_id)
        )),
        "{answers:?}"
    );
}

#[test]
fn what_puts_a_cell_right_is_taken_only_while_nobody_has_written_there_since() {
    for cut in [false, true] {
        for since in [None, Some("=9"), Some("")] {
            let Dismissed {
                mut room,
                mut alice,
                mut right,
                correction,
                span: (start, end),
                rev,
            } = dismissed(11);
            if let Some(value) = since {
                alice.put(
                    &mut room,
                    Intent::SetAttr {
                        id: TABLE,
                        key: "c:0:0".to_owned(),
                        value: (!value.is_empty()).then(|| value.to_owned()),
                    },
                );
            }
            if cut {
                cut_log(&mut room);
            }
            let before = room.project().unwrap();
            let intent = mending(&correction, serde_json::json!([[101, start, end]]));
            let answers = right.offer_as(&mut room, &correction, intent.clone());
            let now = room.project().unwrap();
            if !cut {
                assert_eq!(room.cell_conflicts(rev, cells), Ok(vec![]));
            }
            if since.is_some() {
                assert_outrun(&answers, &correction);
                assert_eq!(now.nodes, before.nodes);
                assert_eq!(room.past(rev + 2), Err(WireErrorCode::InvalidFrame));
            } else {
                assert_eq!(acked(&answers), Some(rev + 1), "{answers:?}");
                assert_eq!(value(&now, "c:0:0"), Some("=1"));
                // Its answer got lost, and it comes again, also once the log was cut short.
                for again in [false, true] {
                    if again {
                        cut_log(&mut room);
                    }
                    let answers = right.offer_as(&mut room, &correction, intent.clone());
                    assert_eq!(acked(&answers), Some(rev + 1), "{answers:?}");
                }
                assert_eq!(room.past(rev + 2), Err(WireErrorCode::InvalidFrame));
            }
        }
    }
}

#[test]
fn a_cell_is_put_right_only_by_who_wrote_there_and_by_the_very_change() {
    for cut in [false, true] {
        for other in [
            "person", "before", "behind", "wider", "writer", "none", "broken",
        ] {
            let person = if other == "person" { 13 } else { 11 };
            let Dismissed {
                mut room,
                mut right,
                correction,
                span: (start, end),
                ..
            } = dismissed(person);
            if cut {
                cut_log(&mut room);
            }
            let mends = match other {
                "person" => serde_json::json!([[101, start, end]]),
                "before" => serde_json::json!([[101, 0, start]]),
                "behind" => serde_json::json!([[101, end, end + 1]]),
                // No change of theirs begins there.
                "wider" => serde_json::json!([[101, start - 1, end + 9]]),
                "writer" => serde_json::json!([[102, start, end]]),
                "none" => serde_json::json!([]),
                _ => serde_json::json!("101"),
            };
            let before = room.project().unwrap();
            let intent = mending(&correction, mends);
            let answers = right.offer_as(&mut room, &correction, intent);
            assert_outrun(&answers, &correction);
            assert_eq!(room.project().unwrap().nodes, before.nodes, "{other}");

            // It is not lost by that: what names the change itself is still taken from its writer.
            let intent = mending(&correction, serde_json::json!([[101, start, end]]));
            let answers = right.offer_as(&mut room, &correction, intent);
            assert_eq!(
                acked(&answers).is_some(),
                person == 11,
                "{other}: {answers:?}"
            );
        }
    }
}

#[test]
fn a_change_with_the_number_of_the_native_engine_is_not_put_right_by_guessing() {
    let mut room = room();
    let mut bob = Writer::join(&mut room, 11, 101);
    let mut right = Writer::visit(&mut room, 31, 11, 3);
    let table = bob.write(node(TABLE, 0, "table"));
    bob.send(&mut room, &table);
    let start = clock(bob.engine.as_ref(), 101);
    let two = bob.write(cell("c:0:0", "=2"));
    bob.send(&mut room, &two);
    let end = clock(bob.engine.as_ref(), 101);
    // The engine goes by where a change ends, and the web editor by where it begins.
    let id = |counter| mint_op_id(SCOPE.doc_id, PeerId(101), counter);
    assert_eq!((table.op_id, two.op_id), (id(start), id(end)));
    for batch in [&table, &two] {
        right.engine.import(&batch.raw).unwrap();
    }
    let correction = right.write(cell("c:0:0", "=1"));
    let before = room.project().unwrap();
    // A native change never says that it puts something right.
    let plain = serde_json::to_value(&correction.intent).unwrap();
    assert!(plain.get("mends").is_none());
    // The receipt with the number `end` is of this very change, and `start` of the one before.
    for span in [[101, start, end], [101, end, end + 1], [101, 0, end]] {
        let intent = mending(&correction, serde_json::json!([span]));
        let answers = right.offer_as(&mut room, &correction, intent);
        assert_outrun(&answers, &correction);
        assert_eq!(room.project().unwrap().nodes, before.nodes, "{span:?}");
    }
}

#[test]
fn a_correction_that_was_taken_in_its_older_form_is_answered_as_the_same_one() {
    for cut in [false, true] {
        let Dismissed {
            mut room,
            mut right,
            correction,
            span: (start, end),
            rev,
            ..
        } = dismissed(11);
        // The older form to the byte: the editor only adds to the text that it had sent.
        let older = serde_json::to_vec(&correction.intent).unwrap();
        let answers = right.offer_as(&mut room, &correction, older.clone());
        assert_eq!(acked(&answers), Some(rev + 1), "{answers:?}");
        if cut {
            cut_log(&mut room);
        }
        let intent = mending(&correction, serde_json::json!([[101, start, end]]));
        assert!(intent.starts_with(&older[..older.len() - 1]));
        let answers = right.offer_as(&mut room, &correction, intent);
        assert_eq!(acked(&answers), Some(rev + 1), "{answers:?}");

        // Nothing else of it may be different.
        let mut other = correction.clone();
        other.intent = cell("c:0:0", "=8");
        let intent = mending(&other, serde_json::json!([[101, start, end]]));
        let answers = right.offer_as(&mut room, &other, intent);
        assert!(
            answers.iter().any(|answer| matches!(
                answer,
                RoomOutbound::Control(FrameBody::Error(error))
                    if error.code == WireErrorCode::DuplicateConflict
            )),
            "{answers:?}"
        );
        assert_eq!(room.past(rev + 2), Err(WireErrorCode::InvalidFrame));
    }
}

#[test]
fn only_cells_written_without_knowing_of_each_other_are_reported() {
    let mut room = room();
    let mut alice = Writer::join(&mut room, 11, 101);
    let mut bob = Writer::join(&mut room, 12, 102);
    let table = alice.write(node(TABLE, 0, "table"));
    alice.send(&mut room, &table);
    let one = alice.write(cell("c:0:0", "1"));
    let known = alice.send(&mut room, &one);
    for batch in [&table, &one] {
        bob.engine.import(&batch.raw).unwrap();
    }
    assert_eq!(room.cell_conflicts(0, cells), Ok(vec![]));

    // Both write the same cell at the same time.
    let two = alice.write(cell("c:0:0", "=2"));
    let three = bob.write(cell("c:0:0", "=3"));
    alice.send(&mut room, &two);
    let rev = bob.send(&mut room, &three);
    let found = room.cell_conflicts(known, cells).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let doc = room.project().unwrap();
    let kept = value(&doc, "c:0:0").unwrap().to_owned();
    assert_eq!((found[0].rev, found[0].target), (rev, TABLE));
    assert_eq!(found[0].actor, bob.session.actor_id);
    assert_eq!(found[0].cell, "c:0:0");
    assert_eq!(found[0].kept.as_deref(), Some(kept.as_str()));
    assert_ne!(found[0].lost, kept);
    assert!(["=2", "=3"].contains(&found[0].lost.as_str()));
    assert_eq!(found[0].won, kept == "=3");
    // Each write to a cell counts, also the one that does not show.
    let written = BTreeMap::from([((TABLE, "c:0:0".to_owned()), vec![rev - 1, rev])]);
    assert_eq!(room.cells_written(known, cells), Ok(written));
    assert_eq!(room.cells_written(rev, cells), Ok(BTreeMap::new()));
    let widths = room.cells_written(0, |key| key == "width");
    assert_eq!(widths, Ok(BTreeMap::new()));
    assert_eq!(room.cell_conflicts(rev, cells), Ok(vec![]));
    // Other attributes are nobody's cell.
    assert_eq!(room.cell_conflicts(0, |key| key == "width"), Ok(vec![]));

    // Different cells at the same time, and the same value twice, need nobody's attention.
    let lost = found[0].lost.clone();
    alice.engine.import(&three.raw).unwrap();
    bob.engine.import(&two.raw).unwrap();
    let ours = [cell("c:1:0", "a"), cell("c:2:0", "same")];
    let theirs = [cell("c:3:0", "b"), cell("c:2:0", "same")];
    let ours = alice.write(Intent::Compound(ours.to_vec()));
    let theirs = bob.write(Intent::Compound(theirs.to_vec()));
    alice.send(&mut room, &ours);
    let quiet = bob.send(&mut room, &theirs);
    assert_eq!(room.cell_conflicts(rev, cells), Ok(vec![]));

    // Putting the lost value back is a change made with everything known.
    let op = OperationId(Uuid::from_u128(0x0D01));
    let person = session(92, 13, 0, DocumentRole::Editor);
    let settled = room
        .write_attribute(
            person,
            op,
            PeerId(302),
            (TABLE, "c:0:0"),
            Some(&lost),
            &OsRandom,
        )
        .unwrap();
    assert_eq!(room.writer(settled), Ok(PeerId(302)));
    assert_eq!(settled, quiet + 1);
    let doc = room.project().unwrap();
    assert_eq!(value(&doc, "c:0:0"), Some(lost.as_str()));
    assert_eq!(room.cell_conflicts(quiet, cells), Ok(vec![]));
}
