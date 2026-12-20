//! S05-01 SDK `DocumentActor` ownership, prepare/commit journaling, reopen op_id uniqueness,
//! stale-checkpoint fresh-peer allocation, and OFFER+UPDATE wire tests.

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerRegistry;
use maktab_protocol::collab::{
    decode_frame_header, decode_offer_cbor, ActionSource, Codec, Cut, Digest, EntityId, FrameKind,
    Intent, LocalOrigin, COLLAB_FRAME_HEADER_LEN, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use maktab_sdk::collab::{DocumentActor, InMemoryJournalStore, JournalStore};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[test]
fn interrupted_journal_and_checkpoint_writes_preserve_last_verified_state() {
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0001));
    let actor_id = ActorId(Uuid::from_u128(0xAD00_0001));
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(doc_id, "desktop-1").unwrap();
    let peer = lease.peer();

    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut actor = DocumentActor::open(
        EngineConfig {
            doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer,
            manifest: Digest([0x22; 32]),
        },
        caps,
        lease,
        InMemoryJournalStore::new(),
    )
    .expect("open actor");

    let n1 = EntityId(Uuid::from_u128(0xED00_0001));
    let origin = LocalOrigin {
        doc_id,
        account_id: actor_id,
        peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Owner,
    };

    // 1. Committed edit + checkpoint succeed.
    let batch1 = actor
        .transact(
            origin,
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    assert_eq!(actor.peer_counter(), 1);
    let cp1 = actor.checkpoint(Cut::Full).unwrap();
    let digest_before = actor.project().unwrap().canonical_digest();

    // 2. Interrupt the next journal write -> live engine was never mutated, counter rolls back!
    actor.store_mut().fail_next_append = true;
    assert!(actor
        .transact(
            LocalOrigin {
                action_group: Uuid::from_u128(2),
                ..origin
            },
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("must not persist"),
            },
        )
        .is_err());
    assert_eq!(actor.peer_counter(), 1);
    assert_eq!(actor.project().unwrap().canonical_digest(), digest_before);
    assert_eq!(actor.store().entries(doc_id).len(), 1);

    // 3. Interrupt checkpoint write -> previous verified checkpoint stays intact!
    actor.store_mut().fail_next_checkpoint = true;
    assert!(actor.checkpoint(Cut::Full).is_err());
    assert_eq!(actor.store().last_checkpoint(doc_id), Some(&cp1));

    // 4. OFFER + UPDATE pair serialization for S05-02 `maktab.collab.v1`.
    let pair = actor.prepare_offer_pair(&batch1, 4).expect("offer pair");
    let offer_hdr = decode_frame_header(&pair.offer_frame).unwrap();
    let update_hdr = decode_frame_header(&pair.update_frame).unwrap();
    assert_eq!(offer_hdr.kind, FrameKind::Offer);
    assert_eq!(update_hdr.kind, FrameKind::Update);
    assert_eq!(update_hdr.seq, offer_hdr.seq + 1);
    let decoded_meta = decode_offer_cbor(&pair.offer_frame[COLLAB_FRAME_HEADER_LEN..]).unwrap();
    assert_eq!(decoded_meta, pair.metadata);
    assert_eq!(
        &pair.update_frame[COLLAB_FRAME_HEADER_LEN..],
        batch1.raw.as_slice()
    );
}

#[test]
fn reopen_never_repeats_op_ids_and_stale_checkpoint_allocates_fresh_peer() {
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0002));
    let actor_id = ActorId(Uuid::from_u128(0xAD00_0002));
    let n1 = EntityId(Uuid::from_u128(0xED00_0002));
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let mut reg = PeerRegistry::new();
    let lease1 = reg.allocate_exclusive(doc_id, "desktop-1").unwrap();
    let peer1 = lease1.peer();

    let cfg = EngineConfig {
        doc_id,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer: peer1,
        manifest: Digest([0x33; 32]),
    };
    let mut actor = DocumentActor::open(cfg, caps, lease1, InMemoryJournalStore::new()).unwrap();

    let mut seen_op_ids = BTreeSet::new();
    let b1 = actor
        .transact(
            LocalOrigin {
                doc_id,
                account_id: actor_id,
                peer: peer1,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            },
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    assert!(seen_op_ids.insert(b1.op_id.0));

    // Take an earlier checkpoint BEFORE b2.
    let earlier_cp = actor.checkpoint(Cut::Full).unwrap();

    let b2 = actor
        .transact(
            LocalOrigin {
                doc_id,
                account_id: actor_id,
                peer: peer1,
                action_group: Uuid::from_u128(2),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            },
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("first"),
            },
        )
        .unwrap();
    assert!(seen_op_ids.insert(b2.op_id.0));
    let latest_cp = actor.checkpoint(Cut::Full).unwrap();

    // Close and reopen the actor using the persisted peer and journal.
    let store = actor.close(&mut reg);
    let persisted = store.load_peer_state(doc_id).expect("persisted peer");
    assert_eq!(persisted.peer, peer1);
    assert_eq!(persisted.counter, 2);

    let lease2 = reg
        .claim_existing(doc_id, persisted.peer, persisted.counter, "desktop-1")
        .unwrap();
    let mut reopened = DocumentActor::open(cfg, caps, lease2, store).unwrap();
    assert_eq!(reopened.peer_counter(), 2);

    // Restoring `latest_cp` (which covers our latest journaled clock) keeps `peer1`.
    let peer_after_latest = reopened.restore(&latest_cp, &mut reg).unwrap();
    assert_eq!(peer_after_latest, peer1);

    // Next edit after reopen MUST mint a brand-new op_id (counter 3), never repeating b1 or b2.
    let b3 = reopened
        .transact(
            LocalOrigin {
                doc_id,
                account_id: actor_id,
                peer: peer1,
                action_group: Uuid::from_u128(3),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            },
            Intent::TextInsert {
                target: n1,
                pos: 5,
                text: String::from(" second"),
            },
        )
        .unwrap();
    assert_eq!(reopened.peer_counter(), 3);
    assert!(
        seen_op_ids.insert(b3.op_id.0),
        "reopened actor repeated an op_id"
    );

    // Restoring `earlier_cp` (which does NOT cover our journaled clock for peer1) MUST
    // allocate a fresh random PeerId!
    let fresh_peer = reopened.restore(&earlier_cp, &mut reg).unwrap();
    assert_ne!(
        fresh_peer, peer1,
        "restoring a checkpoint behind the peer's journaled clock must allocate a fresh peer"
    );
    assert_eq!(reopened.peer(), fresh_peer);
}
