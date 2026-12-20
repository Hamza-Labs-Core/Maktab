//! S05-01 SDK `DocumentActor` ownership, atomic journal rollback, and OFFER+UPDATE wire tests.

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerRegistry;
use maktab_protocol::collab::{
    decode_frame_header, decode_offer_cbor, ActionSource, Codec, Cut, Digest, EntityId, FrameKind,
    Intent, LocalOrigin, COLLAB_FRAME_HEADER_LEN, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use maktab_sdk::collab::{DocumentActor, InMemoryJournalStore, JournalStore};
use std::collections::BTreeMap;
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

    // 2. Interrupt the next journal write -> state & peer counter roll back cleanly!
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
