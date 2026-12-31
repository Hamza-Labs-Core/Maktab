//! Earlier revisions of a live room: reading one, going back to one, and finding the cells
//! that two people wrote without knowing of each other.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::OsRandom;
use maktab_protocol::collab::{
    ActionSource, Batch, Codec, Cut, Digest, EntityId, FrameBody, HelloPayload, Intent,
    LocalOrigin, OfferMetadata, PeerId, WireErrorCode, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, OperationId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    upload_and_verify_checkpoint, AuthSessionRef, AuthenticatedSession, CheckpointCutKind,
    CompactionConfig, InMemoryCheckpointBlobStore, InMemoryRoomWalStore, RoomActor, RoomCipherKey,
    RoomOutbound, RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard,
};
use std::collections::BTreeMap;
use uuid::Uuid;

type Actor = RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>;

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
        TestRoomPolicyGuard::permissive(),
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
        let session = session(person, person, peer, DocumentRole::Editor);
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

    fn send(&mut self, room: &mut Actor, batch: &Batch) -> u64 {
        self.sent += 1;
        let offer = OfferMetadata::from_parts(
            batch.op_id,
            batch.peer,
            batch.base.clone(),
            serde_json::to_vec(&batch.intent).unwrap(),
            batch.raw.len(),
            Digest(maktab_crypto::sha256(&batch.raw)),
            1,
        )
        .unwrap();
        let answers = room.handle_client_offer(
            self.session.session_id,
            &offer,
            &batch.raw,
            self.sent,
            &OsRandom,
        );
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
    assert!(room
        .write_attribute(viewer, op, TABLE, "c:0:0", Some("1"), &OsRandom)
        .is_err());
    assert_eq!(room.past(2), Err(WireErrorCode::InvalidFrame));
    assert_eq!(room.receipt(op), Ok(None));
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
        .write_attribute(person, op, TABLE, "c:0:0", Some(&lost), &OsRandom)
        .unwrap();
    assert_eq!(settled, quiet + 1);
    let doc = room.project().unwrap();
    assert_eq!(value(&doc, "c:0:0"), Some(lost.as_str()));
    assert_eq!(room.cell_conflicts(quiet, cells), Ok(vec![]));
}
