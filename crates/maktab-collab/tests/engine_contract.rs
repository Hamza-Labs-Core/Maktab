//! S05-01 TDD contract, property, convergence, and cross-codec tests for `CollabEngine`.

use maktab_collab::engine::loro::{MAX_LORO_PENDING_AGE_IMPORTS, MAX_LORO_PENDING_UPDATES};
use maktab_collab::engine::yrs::MAX_YRS_PENDING_PER_WRITER;
use maktab_collab::engine::{
    utf16_to_scalar_offset, CollabEngine, EngineCapabilities, EngineConfig, S00_03_VERDICT,
};
use maktab_collab::identity::{
    is_valid_writer_peer, mint_entity_id, PeerRegistry, GENESIS_PEER_ID,
};
use maktab_collab::semantic::{coalesce_runs, SemanticDoc};
use maktab_collab::{migrate_codec, open_engine};
use maktab_protocol::collab::{
    decode_frame_header, decode_offer_cbor, encode_frame_header, encode_offer_cbor, ActionSource,
    Applied, Codec, CollabError, CollabMessage, CollabShortcut, Cut, Digest, Effect, EffectKind,
    EntityId, FrameHeader, FrameKind, Intent, IntentErrorCode, LocalOrigin, OfferMetadata, PeerId,
    Stamp, COLLAB_SCHEMA_VERSION, MAX_WRITER_PEER_ID,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, OperationId};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const _: () = assert!(S00_03_VERDICT.loro_approved);

fn doc_id(n: u128) -> DocumentId {
    DocumentId(Uuid::from_u128(0x5010_0000 + n))
}

fn actor_id(n: u128) -> ActorId {
    ActorId(Uuid::from_u128(0xA010_0000 + n))
}

fn entity(n: u128) -> EntityId {
    EntityId(Uuid::from_u128(0xE010_0000 + n))
}

fn origin(doc: DocumentId, actor: ActorId, peer: PeerId, group: u128) -> LocalOrigin {
    LocalOrigin {
        doc_id: doc,
        account_id: actor,
        peer,
        action_group: Uuid::from_u128(0x6000 + group),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    }
}

fn both_caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    }
}

fn make_engine(codec: Codec, doc: DocumentId, peer: PeerId, epoch: u32) -> Box<dyn CollabEngine> {
    let cfg = EngineConfig {
        doc_id: doc,
        codec,
        schema: COLLAB_SCHEMA_VERSION,
        epoch,
        peer,
        manifest: Digest([0x42; 32]),
    };
    open_engine(cfg, both_caps()).expect("open engine")
}

#[test]
fn s00_03_verdict_enables_loro_primary_and_yrs_is_off_by_default() {
    assert_eq!(S00_03_VERDICT.primary, Codec::LoroV1);
    let default_caps = EngineCapabilities::default();
    assert!(default_caps.is_enabled(Codec::LoroV1));
    assert!(!default_caps.is_enabled(Codec::YrsV1));

    // Default capabilities open LoroV1 cleanly and reject YrsV1 with CodecDisabled.
    let loro_cfg = EngineConfig {
        doc_id: doc_id(1),
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer: PeerId(10),
        manifest: Digest::ZERO,
    };
    assert!(open_engine(loro_cfg, default_caps).is_ok());

    let yrs_cfg = EngineConfig {
        codec: Codec::YrsV1,
        ..loro_cfg
    };
    let err = open_engine(yrs_cfg, default_caps)
        .err()
        .expect("yrs off by default");
    assert_eq!(
        err,
        CollabError::CodecDisabled {
            codec: Codec::YrsV1
        }
    );
}

#[test]
fn round_trip_stamps_checkpoints_and_stable_ids_across_both_codecs() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(10);
        let a = actor_id(1);
        let mut eng = make_engine(codec, doc, PeerId(11), 1);

        let root_id = mint_entity_id(doc, Digest([7; 32]), "word/document.xml#root");
        let child_id = mint_entity_id(doc, Digest([7; 32]), "word/document.xml#p1");
        assert_eq!(
            root_id,
            mint_entity_id(doc, Digest([7; 32]), "word/document.xml#root")
        );

        let b1 = eng
            .transact(
                origin(doc, a, PeerId(11), 1),
                Intent::CreateNode {
                    id: root_id,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("section"),
                    attrs: BTreeMap::from([(String::from("dir"), String::from("rtl"))]),
                },
            )
            .expect("create root");
        assert_eq!(b1.peer, PeerId(11));
        assert_eq!(b1.base.codec, codec);

        eng.transact(
            origin(doc, a, PeerId(11), 2),
            Intent::CreateNode {
                id: child_id,
                parent: Some(root_id),
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .expect("create child");

        eng.transact(
            origin(doc, a, PeerId(11), 3),
            Intent::TextInsert {
                target: child_id,
                pos: 0,
                text: String::from("عَقْد ١٢ A3"),
            },
        )
        .expect("insert bilingual text");

        let cp = eng.checkpoint(Cut::Full).expect("full checkpoint");
        assert_eq!(cp.at.codec, codec);
        assert_eq!(cp.manifest, Digest([0x42; 32]));
        assert!(cp.pending.is_none());

        let mut restored = make_engine(codec, doc, PeerId(22), 1);
        restored.restore(&cp).expect("restore checkpoint");
        assert_eq!(
            eng.project().unwrap().canonical_digest(),
            restored.project().unwrap().canonical_digest()
        );
        assert_eq!(
            restored.project().unwrap().plain_text(child_id).as_deref(),
            Some("عَقْد ١٢ A3")
        );
    }
}

#[test]
fn typed_errors_leave_actor_state_unchanged() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(20);
        let a = actor_id(1);
        let mut eng = make_engine(codec, doc, PeerId(31), 2);
        let n1 = entity(1);
        eng.transact(
            origin(doc, a, PeerId(31), 1),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
        let before_stamp = eng.stamp();
        let before_digest = eng.project().unwrap().canonical_digest();

        // 1. WrongCodec on delta & restore
        let other = match codec {
            Codec::LoroV1 => Codec::YrsV1,
            Codec::YrsV1 => Codec::LoroV1,
        };
        let wrong_stamp = Stamp {
            codec: other,
            ..before_stamp.clone()
        };
        assert_eq!(
            eng.delta(&wrong_stamp),
            Err(CollabError::WrongCodec {
                expected: codec,
                actual: other
            })
        );
        let mut wrong_cp = eng.checkpoint(Cut::Full).unwrap();
        wrong_cp.at.codec = other;
        assert_eq!(
            eng.restore(&wrong_cp),
            Err(CollabError::WrongCodec {
                expected: codec,
                actual: other
            })
        );

        // 2. StaleEpoch on delta & restore
        let stale_stamp = Stamp {
            epoch: 1,
            ..before_stamp.clone()
        };
        assert_eq!(
            eng.delta(&stale_stamp),
            Err(CollabError::StaleEpoch {
                expected: 2,
                actual: 1
            })
        );
        let mut stale_cp = eng.checkpoint(Cut::Full).unwrap();
        stale_cp.at.epoch = 1;
        assert_eq!(
            eng.restore(&stale_cp),
            Err(CollabError::StaleEpoch {
                expected: 2,
                actual: 1
            })
        );

        // 3. SchemaDrift on delta & restore
        let drift_stamp = Stamp {
            schema: COLLAB_SCHEMA_VERSION + 1,
            ..before_stamp.clone()
        };
        assert_eq!(
            eng.delta(&drift_stamp),
            Err(CollabError::SchemaDrift {
                expected: COLLAB_SCHEMA_VERSION,
                actual: COLLAB_SCHEMA_VERSION + 1
            })
        );

        // 4. MissingBase on corrupt vector
        let bad_base = Stamp {
            vector: vec![0xff, 0xfe, 0xfd, 0xfc, 0xfb],
            ..before_stamp.clone()
        };
        assert_eq!(eng.delta(&bad_base), Err(CollabError::MissingBase));

        // 5. Corrupt import bytes
        assert!(eng.import(&[0xde, 0xad, 0xbe, 0xef]).is_err());

        // 6. PermissionDenied for Viewer
        let mut viewer_origin = origin(doc, a, PeerId(31), 99);
        viewer_origin.role = DocumentRole::Viewer;
        assert_eq!(
            eng.transact(
                viewer_origin,
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("forbidden"),
                },
            ),
            Err(CollabError::PermissionDenied)
        );

        // 7. Reused/wrong peer origin
        let wrong_peer = origin(doc, a, PeerId(999), 100);
        assert_eq!(
            eng.transact(
                wrong_peer,
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("wrong peer"),
                },
            ),
            Err(CollabError::ReusedPeer { peer: PeerId(999) })
        );

        // 8. State is completely unchanged after every failed operation.
        assert_eq!(eng.stamp(), before_stamp);
        assert_eq!(eng.project().unwrap().canonical_digest(), before_digest);
    }
}

#[test]
fn peer_registries_mint_non_colliding_random_peers_reserve_genesis_and_restore_counters() {
    let mut reg_a = PeerRegistry::new();
    let mut reg_b = PeerRegistry::new();
    let d = doc_id(30);

    // Two independent registries (e.g. two devices or restarts) allocate random 53-bit peers
    // that never collide and never allocate PeerId(0) or GENESIS_PEER_ID.
    let mut seen = BTreeSet::new();
    for i in 0..32 {
        let la = reg_a.allocate_exclusive(d, format!("dev-a-{i}")).unwrap();
        let lb = reg_b.allocate_exclusive(d, format!("dev-b-{i}")).unwrap();
        assert!(is_valid_writer_peer(la.peer()));
        assert!(is_valid_writer_peer(lb.peer()));
        assert_ne!(la.peer(), GENESIS_PEER_ID);
        assert_ne!(lb.peer(), GENESIS_PEER_ID);
        assert!(seen.insert(la.peer()), "collision in registry A");
        assert!(
            seen.insert(lb.peer()),
            "collision across registries A and B"
        );
    }

    // Reserved GENESIS_PEER_ID cannot be claimed by a writer.
    assert_eq!(
        reg_a.claim_existing(d, GENESIS_PEER_ID, 0, "writer"),
        Err(CollabError::ReusedPeer {
            peer: GENESIS_PEER_ID
        })
    );

    // Claiming an already live peer fails closed with ReusedPeer.
    let mut reg_c = PeerRegistry::new();
    let lease_c = reg_c.allocate_exclusive(d, "writer-c").unwrap();
    let peer_c = lease_c.peer();
    assert_eq!(
        reg_c.claim_existing(d, peer_c, 7, "cloned-profile"),
        Err(CollabError::ReusedPeer { peer: peer_c })
    );

    // After clean release, claiming the persisted peer restores its persisted counter.
    reg_c.release(lease_c);
    let reopened = reg_c.claim_existing(d, peer_c, 42, "writer-c").unwrap();
    assert_eq!(reopened.peer(), peer_c);
    assert_eq!(reopened.counter(), 42);
}

#[test]
fn shallow_cut_works_on_loro_and_rejects_pending_or_yrs() {
    let doc = doc_id(40);
    let a = actor_id(1);
    let n1 = entity(40);

    let mut yrs = make_engine(Codec::YrsV1, doc, PeerId(10), 1);
    yrs.transact(
        origin(doc, a, PeerId(10), 1),
        Intent::CreateNode {
            id: n1,
            parent: None,
            index: Some(0),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
    )
    .unwrap();
    assert_eq!(
        yrs.checkpoint(Cut::Shallow { frontier: vec![] }),
        Err(CollabError::UnsupportedCut)
    );

    let mut loro = make_engine(Codec::LoroV1, doc, PeerId(10), 1);
    loro.transact(
        origin(doc, a, PeerId(10), 1),
        Intent::CreateNode {
            id: n1,
            parent: None,
            index: Some(0),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
    )
    .unwrap();
    loro.transact(
        origin(doc, a, PeerId(10), 2),
        Intent::TextInsert {
            target: n1,
            pos: 0,
            text: String::from("v1"),
        },
    )
    .unwrap();
    let cut_frontier = loro.stamp().frontier;
    let shallow_cp = loro
        .checkpoint(Cut::Shallow {
            frontier: cut_frontier,
        })
        .expect("loro shallow checkpoint");
    let mut restored = make_engine(Codec::LoroV1, doc, PeerId(20), 1);
    restored.restore(&shallow_cp).expect("restore shallow");
    assert_eq!(
        restored.project().unwrap().plain_text(n1).as_deref(),
        Some("v1")
    );
}

#[test]
fn pending_b_before_a_checkpoint_restore_then_deliver_a_converges() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(50);
        let a = actor_id(1);
        let n1 = entity(50);

        let mut writer = make_engine(codec, doc, PeerId(10), 1);
        let genesis = writer
            .transact(
                origin(doc, a, PeerId(10), 1),
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let batch_a = writer
            .transact(
                origin(doc, a, PeerId(10), 2),
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("Alpha "),
                },
            )
            .unwrap();
        let batch_b = writer
            .transact(
                origin(doc, a, PeerId(10), 3),
                Intent::TextInsert {
                    target: n1,
                    pos: 6,
                    text: String::from("Beta"),
                },
            )
            .unwrap();

        let mut replica = make_engine(codec, doc, PeerId(20), 1);
        replica.import(&genesis.raw).unwrap();
        let applied_b = replica.import(&batch_b.raw).unwrap();
        assert!(
            applied_b.pending,
            "B before A must be pending for {codec:?}"
        );

        if codec == Codec::LoroV1 {
            let f = replica.stamp().frontier;
            assert_eq!(
                replica.checkpoint(Cut::Shallow { frontier: f }),
                Err(CollabError::MissingBase)
            );
        }

        let cp = replica.checkpoint(Cut::Full).unwrap();
        assert!(
            cp.pending.is_some(),
            "checkpoint must include pending sidecar for {codec:?}"
        );

        let mut fresh = make_engine(codec, doc, PeerId(30), 1);
        fresh.restore(&cp).unwrap();
        let applied_a = fresh.import(&batch_a.raw).unwrap();
        assert!(!applied_a.pending, "delivering A resolves pending B");

        assert_eq!(
            writer.project().unwrap().canonical_digest(),
            fresh.project().unwrap().canonical_digest(),
            "converged state mismatch for {codec:?}"
        );
        assert_eq!(
            fresh.project().unwrap().plain_text(n1).as_deref(),
            Some("Alpha Beta")
        );
    }
}

/// One writer's gap frames (each waits for the withheld `gap`) fill only its own per-writer
/// share of the pending buffer; the shared count cap is covered by the engine's unit tests.
#[test]
fn yrs_pending_buffer_enforces_per_writer_cap() {
    let doc = doc_id(55);
    let a = actor_id(1);
    let n1 = entity(55);

    let mut writer = make_engine(Codec::YrsV1, doc, PeerId(10), 1);
    let genesis = writer
        .transact(
            origin(doc, a, PeerId(10), 1),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    // Withhold `gap` so every subsequent update from `writer` is pending on `replica`.
    let _gap = writer
        .transact(
            origin(doc, a, PeerId(10), 2),
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("g"),
            },
        )
        .unwrap();

    let mut replica = make_engine(Codec::YrsV1, doc, PeerId(20), 1);
    replica.import(&genesis.raw).unwrap();

    for i in 0..MAX_YRS_PENDING_PER_WRITER {
        let b = writer
            .transact(
                origin(doc, a, PeerId(10), 10 + i as u128),
                Intent::SetMetadata {
                    key: format!("k{i}"),
                    value: Some(String::from("v")),
                },
            )
            .unwrap();
        assert!(replica.import(&b.raw).unwrap().pending);
    }
    let overflow = writer
        .transact(
            origin(doc, a, PeerId(10), 99_999),
            Intent::SetMetadata {
                key: String::from("overflow"),
                value: Some(String::from("v")),
            },
        )
        .unwrap();
    assert_eq!(
        replica.import(&overflow.raw),
        Err(CollabError::BudgetExceeded)
    );

    // The first writer's full share leaves room for a second writer's out-of-order frames.
    let mut second = make_engine(Codec::YrsV1, doc, PeerId(11), 1);
    second.import(&genesis.raw).unwrap();
    let mut second_frames = ["s0", "s1"].into_iter().zip(1u128..).map(|(key, group)| {
        second
            .transact(
                origin(doc, a, PeerId(11), group),
                Intent::SetMetadata {
                    key: String::from(key),
                    value: Some(String::from("v")),
                },
            )
            .unwrap()
    });
    let (s0, s1) = (second_frames.next().unwrap(), second_frames.next().unwrap());
    assert!(
        replica
            .import(&s1.raw)
            .expect("second writer still buffers")
            .pending
    );
    replica.import(&s0.raw).expect("its past arrives");
    let metadata = replica.project().unwrap().metadata;
    assert!(metadata.contains_key("s0") && metadata.contains_key("s1"));
}

#[test]
fn loro_pending_buffer_enforces_count_cap_and_allows_missing_prerequisite() {
    let doc = doc_id(32);
    let a = actor_id(1);
    let n1 = entity(320);

    let mut writer = make_engine(Codec::LoroV1, doc, PeerId(10), 1);
    let genesis = writer
        .transact(
            origin(doc, a, PeerId(10), 1),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    // Withhold `gap` so every subsequent update from `writer` is buffered as pending on `replica`.
    let gap = writer
        .transact(
            origin(doc, a, PeerId(10), 2),
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("g"),
            },
        )
        .unwrap();

    let mut replica = make_engine(Codec::LoroV1, doc, PeerId(20), 1);
    replica.import(&genesis.raw).unwrap();

    for i in 0..MAX_LORO_PENDING_UPDATES {
        let b = writer
            .transact(
                origin(doc, a, PeerId(10), 10 + i as u128),
                Intent::SetMetadata {
                    key: format!("k{i}"),
                    value: Some(String::from("v")),
                },
            )
            .unwrap();
        assert!(replica.import(&b.raw).unwrap().pending);
    }
    let overflow = writer
        .transact(
            origin(doc, a, PeerId(10), 99_999),
            Intent::SetMetadata {
                key: String::from("overflow"),
                value: Some(String::from("v")),
            },
        )
        .unwrap();
    assert_eq!(
        replica.import(&overflow.raw),
        Err(CollabError::BudgetExceeded)
    );

    // Delivering the missing prerequisite `gap` while at cap MUST still succeed and flush all
    // 256 buffered pending updates without deadlocking!
    let flushed = replica
        .import(&gap.raw)
        .expect("gap unlocks pending buffer");
    assert!(!flushed.pending);
    assert_eq!(
        replica.project().unwrap().plain_text(n1).as_deref(),
        Some("g")
    );
    assert_eq!(
        replica
            .project()
            .unwrap()
            .metadata
            .get("k0")
            .map(String::as_str),
        Some("v")
    );
}

#[test]
fn property_three_offline_peers_reordered_duplicated_moves_marks_and_text_converge() {
    fn next_u64(state: &mut u64) -> u64 {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    for codec in [Codec::LoroV1, Codec::YrsV1] {
        for seed in [1u64, 7, 42, 1337, 99_991] {
            let mut rng = seed;
            let doc = doc_id(100 + u128::from(seed));
            let root = entity(1000);
            let child_a = entity(1001);
            let child_b = entity(1002);
            let child_c = entity(1003);
            let list_id = entity(2000);

            let mut gen = make_engine(codec, doc, PeerId(10), 1);
            for (g, intent) in [
                (
                    1u128,
                    Intent::CreateNode {
                        id: root,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("doc"),
                        attrs: BTreeMap::new(),
                    },
                ),
                (
                    2,
                    Intent::CreateNode {
                        id: child_a,
                        parent: Some(root),
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                ),
                (
                    3,
                    Intent::CreateNode {
                        id: child_b,
                        parent: Some(root),
                        index: Some(1),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                ),
                (
                    4,
                    Intent::CreateNode {
                        id: child_c,
                        parent: Some(root),
                        index: Some(2),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                ),
                (
                    5,
                    Intent::TextInsert {
                        target: child_a,
                        pos: 0,
                        text: String::from("بداية Start"),
                    },
                ),
                (
                    6,
                    Intent::ListInsert {
                        list_id,
                        index: 0,
                        item_id: entity(2001),
                        value: String::from("r0"),
                    },
                ),
                (
                    7,
                    Intent::ListInsert {
                        list_id,
                        index: 1,
                        item_id: entity(2002),
                        value: String::from("r1"),
                    },
                ),
            ] {
                gen.transact(origin(doc, actor_id(1), PeerId(10), g), intent)
                    .unwrap();
            }
            let gen_cp = gen.checkpoint(Cut::Full).unwrap();

            let mut peers: Vec<Box<dyn CollabEngine>> = (0..3u64)
                .map(|idx| {
                    let mut p = make_engine(codec, doc, PeerId(100 + idx), 1);
                    p.restore(&gen_cp).unwrap();
                    p
                })
                .collect();

            let mut updates_per_peer: Vec<Vec<Vec<u8>>> = vec![Vec::new(); 3];

            updates_per_peer[0].push(
                peers[0]
                    .transact(
                        origin(doc, actor_id(10), PeerId(100), 10),
                        Intent::MoveNode {
                            id: child_c,
                            new_parent: Some(child_b),
                            index: Some(0),
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[0].push(
                peers[0]
                    .transact(
                        origin(doc, actor_id(10), PeerId(100), 11),
                        Intent::TextMark {
                            target: child_a,
                            start: 0,
                            end: 5,
                            key: String::from("bold"),
                            value: String::from("true"),
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[0].push(
                peers[0]
                    .transact(
                        origin(doc, actor_id(10), PeerId(100), 12),
                        Intent::SetAttr {
                            id: child_a,
                            key: String::from("align"),
                            value: Some(String::from("right")),
                        },
                    )
                    .unwrap()
                    .raw,
            );

            updates_per_peer[1].push(
                peers[1]
                    .transact(
                        origin(doc, actor_id(11), PeerId(101), 20),
                        Intent::MoveNode {
                            id: child_b,
                            new_parent: Some(child_c),
                            index: Some(0),
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[1].push(
                peers[1]
                    .transact(
                        origin(doc, actor_id(11), PeerId(101), 21),
                        Intent::TextInsert {
                            target: child_a,
                            pos: 5,
                            text: String::from(" عَقْد"),
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[1].push(
                peers[1]
                    .transact(
                        origin(doc, actor_id(11), PeerId(101), 22),
                        Intent::SetAttr {
                            id: child_a,
                            key: String::from("align"),
                            value: Some(String::from("justify")),
                        },
                    )
                    .unwrap()
                    .raw,
            );

            updates_per_peer[2].push(
                peers[2]
                    .transact(
                        origin(doc, actor_id(12), PeerId(102), 30),
                        Intent::ListMove {
                            list_id,
                            from: 1,
                            to: 0,
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[2].push(
                peers[2]
                    .transact(
                        origin(doc, actor_id(12), PeerId(102), 31),
                        Intent::TextInsert {
                            target: child_a,
                            pos: 0,
                            text: String::from("[P2] "),
                        },
                    )
                    .unwrap()
                    .raw,
            );
            updates_per_peer[2].push(
                peers[2]
                    .transact(
                        origin(doc, actor_id(12), PeerId(102), 32),
                        Intent::ListInsert {
                            list_id,
                            index: 1,
                            item_id: entity(2003),
                            value: String::from("r2"),
                        },
                    )
                    .unwrap()
                    .raw,
            );

            for (target_idx, peer) in peers.iter_mut().enumerate() {
                let mut inbox: Vec<Vec<u8>> = Vec::new();
                for (src_idx, list) in updates_per_peer.iter().enumerate() {
                    if src_idx != target_idx {
                        for u in list {
                            inbox.push(u.clone());
                            if next_u64(&mut rng).is_multiple_of(2) {
                                inbox.push(u.clone());
                            }
                        }
                    }
                }
                for i in (1..inbox.len()).rev() {
                    let j = (next_u64(&mut rng) as usize) % (i + 1);
                    inbox.swap(i, j);
                }
                for raw in &inbox {
                    peer.import(raw).expect("import shuffled/duplicated update");
                }
            }

            let d0 = peers[0].project().unwrap().canonical_digest();
            let d1 = peers[1].project().unwrap().canonical_digest();
            let d2 = peers[2].project().unwrap().canonical_digest();
            assert_eq!(d0, d1, "peers 0 and 1 diverged for {codec:?} seed={seed}");
            assert_eq!(d1, d2, "peers 1 and 2 diverged for {codec:?} seed={seed}");
            assert!(
                peers[0].project().unwrap().is_tree_acyclic(),
                "tree must remain acyclic after concurrent moves ({codec:?}, seed={seed})"
            );
        }
    }
}

#[test]
fn shadowed_writes_resolve_exact_entity_and_field_without_fallback() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(60);
        let n0 = entity(59);
        let n1 = entity(60);
        let mut p_low = make_engine(codec, doc, PeerId(10), 1);
        let gen0 = p_low
            .transact(
                origin(doc, actor_id(1), PeerId(10), 1),
                Intent::CreateNode {
                    id: n0,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let gen1 = p_low
            .transact(
                origin(doc, actor_id(1), PeerId(10), 2),
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(1),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let mut p_high = make_engine(codec, doc, PeerId(900), 1);
        p_high.import(&gen0.raw).unwrap();
        p_high.import(&gen1.raw).unwrap();

        let b_low = p_low
            .transact(
                origin(doc, actor_id(1), PeerId(10), 3),
                Intent::SetAttr {
                    id: n1,
                    key: String::from("status"),
                    value: Some(String::from("draft")),
                },
            )
            .unwrap();
        let _b_high = p_high
            .transact(
                origin(doc, actor_id(2), PeerId(900), 3),
                Intent::SetAttr {
                    id: n1,
                    key: String::from("status"),
                    value: Some(String::from("final")),
                },
            )
            .unwrap();

        let applied = p_high.import(&b_low.raw).unwrap();
        assert!(
            applied.effects.effects.iter().any(|e| {
                e.shadowed
                    && e.entity == n1
                    && e.kind == EffectKind::AttrWrite
                    && e.field.as_deref() == Some("status")
            }),
            "shadowed write must resolve exact entity n1 and field 'status' for {codec:?}, got {:?}",
            applied.effects.effects
        );
    }
}

#[test]
fn cross_codec_deleted_parent_hides_descendants_identically() {
    let doc = doc_id(65);
    let a = actor_id(1);
    let root = entity(650);
    let parent = entity(651);
    let child = entity(652);
    let grandchild = entity(653);
    let sibling = entity(654);

    let intents = vec![
        Intent::CreateNode {
            id: root,
            parent: None,
            index: Some(0),
            node_kind: String::from("doc"),
            attrs: BTreeMap::new(),
        },
        Intent::CreateNode {
            id: parent,
            parent: Some(root),
            index: Some(0),
            node_kind: String::from("section"),
            attrs: BTreeMap::new(),
        },
        Intent::CreateNode {
            id: child,
            parent: Some(parent),
            index: Some(0),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
        Intent::CreateNode {
            id: grandchild,
            parent: Some(child),
            index: Some(0),
            node_kind: String::from("span"),
            attrs: BTreeMap::new(),
        },
        Intent::CreateNode {
            id: sibling,
            parent: Some(root),
            index: Some(1),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
        Intent::DeleteNode { id: parent },
    ];

    let mut loro = make_engine(Codec::LoroV1, doc, PeerId(17), 1);
    let mut yrs = make_engine(Codec::YrsV1, doc, PeerId(17), 1);
    for (idx, intent) in intents.into_iter().enumerate() {
        loro.transact(origin(doc, a, PeerId(17), idx as u128 + 1), intent.clone())
            .unwrap();
        yrs.transact(origin(doc, a, PeerId(17), idx as u128 + 1), intent)
            .unwrap();
    }

    let loro_sem = loro.project().unwrap();
    let yrs_sem = yrs.project().unwrap();
    assert!(!loro_sem.nodes.contains_key(&parent));
    assert!(!loro_sem.nodes.contains_key(&child));
    assert!(!loro_sem.nodes.contains_key(&grandchild));
    assert!(loro_sem.nodes.contains_key(&sibling));
    assert_eq!(
        loro_sem, yrs_sem,
        "Loro and Yrs must both hide deleted parent's entire subtree identically"
    );
}

#[test]
fn cross_codec_fixture_and_epoch_migration_preserve_exact_semantics() {
    let doc = doc_id(70);
    let a = actor_id(1);
    let n1 = entity(701);
    let n2 = entity(702);
    let list_id = entity(703);

    let intents = vec![
        Intent::CreateNode {
            id: n1,
            parent: None,
            index: Some(0),
            node_kind: String::from("section"),
            attrs: BTreeMap::from([(String::from("lang"), String::from("ar"))]),
        },
        Intent::CreateNode {
            id: n2,
            parent: Some(n1),
            index: Some(0),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
        Intent::TextInsert {
            target: n2,
            pos: 0,
            text: String::from("تقرير مالي 2026"),
        },
        Intent::ListInsert {
            list_id,
            index: 0,
            item_id: entity(704),
            value: String::from("sheet-1"),
        },
    ];

    let mut loro = make_engine(Codec::LoroV1, doc, PeerId(7), 1);
    let mut yrs = make_engine(Codec::YrsV1, doc, PeerId(7), 1);
    for (idx, intent) in intents.into_iter().enumerate() {
        loro.transact(origin(doc, a, PeerId(7), idx as u128 + 1), intent.clone())
            .unwrap();
        yrs.transact(origin(doc, a, PeerId(7), idx as u128 + 1), intent)
            .unwrap();
    }

    assert_eq!(
        loro.project().unwrap(),
        yrs.project().unwrap(),
        "Loro and Yrs must produce identical SemanticDoc on shared fixture"
    );

    let migrated = migrate_codec(loro.as_mut(), Codec::YrsV1, doc, PeerId(8), both_caps())
        .expect("codec migration");
    assert_eq!(migrated.new_engine.stamp().codec, Codec::YrsV1);
    assert_eq!(migrated.new_engine.stamp().epoch, 2);
    assert_eq!(migrated.archived_checkpoint.at.epoch, 1);
    assert_eq!(migrated.archived_checkpoint.at.codec, Codec::LoroV1);
    assert_eq!(
        migrated.new_engine.project().unwrap().canonical_digest(),
        loro.project().unwrap().canonical_digest()
    );
}

#[test]
fn utf16_surrogate_boundary_rejected_cleanly() {
    let text = "a😀b";
    assert_eq!(utf16_to_scalar_offset(text, 0), Ok(0));
    assert_eq!(utf16_to_scalar_offset(text, 1), Ok(1));
    assert_eq!(
        utf16_to_scalar_offset(text, 2),
        Err(CollabError::InvalidIntent {
            code: IntentErrorCode::InvalidUtf16Boundary
        })
    );
    assert_eq!(utf16_to_scalar_offset(text, 3), Ok(2));
    assert_eq!(utf16_to_scalar_offset(text, 4), Ok(3));
}

#[test]
fn cbor_offer_and_36_byte_frame_header_round_trip_and_reject_malformed_and_zero_peer() {
    let header = FrameHeader {
        kind: FrameKind::Offer,
        doc_id: doc_id(88),
        epoch: 3,
        seq: 42,
        payload_len: 128,
    };
    let encoded_hdr = encode_frame_header(header).unwrap();
    assert_eq!(encoded_hdr.len(), 36);
    assert_eq!(&encoded_hdr[0..2], b"MK");
    assert_eq!(decode_frame_header(&encoded_hdr).unwrap(), header);

    let mut bad_flags = encoded_hdr;
    bad_flags[5] = 1;
    assert!(decode_frame_header(&bad_flags).is_err());

    let offer = OfferMetadata {
        op_id: OperationId(Uuid::from_u128(0x7777)),
        peer: PeerId(55),
        base: Stamp {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 3,
            vector: vec![1, 2, 3],
            frontier: vec![4, 5],
        },
        intent_json: br#"{"kind":"set_metadata","key":"title","value":"x"}"#.to_vec(),
        bytes: 16,
        sha256: Digest([0xaa; 32]),
        lsn: Some(9),
        actor: Some(actor_id(5)),
        policy_rev: 2,
        peer_counter: None,
    };
    let cbor = encode_offer_cbor(&offer).unwrap();
    assert_eq!(decode_offer_cbor(&cbor).unwrap(), offer);

    // Reject peer == 0, reserved GENESIS_PEER_ID (1), and peer > MAX_WRITER_PEER_ID (2^53 - 1).
    for bad_peer in [PeerId(0), GENESIS_PEER_ID, PeerId(MAX_WRITER_PEER_ID + 1)] {
        let bad_offer = OfferMetadata {
            peer: bad_peer,
            ..offer.clone()
        };
        let bad_cbor = encode_offer_cbor(&bad_offer).unwrap();
        assert!(
            decode_offer_cbor(&bad_cbor).is_err(),
            "decode_offer_cbor must reject {bad_peer:?}"
        );
    }

    // Boundary valid writer peers (2 and 2^53 - 1) must round-trip cleanly.
    for good_peer in [PeerId(2), PeerId(MAX_WRITER_PEER_ID)] {
        let good_offer = OfferMetadata {
            peer: good_peer,
            ..offer.clone()
        };
        let good_cbor = encode_offer_cbor(&good_offer).unwrap();
        assert_eq!(decode_offer_cbor(&good_cbor).unwrap(), good_offer);
    }

    assert!(decode_offer_cbor(&[0xbf, 0xff]).is_err());
    assert!(decode_offer_cbor(&cbor[..cbor.len() - 3]).is_err());
}

#[test]
fn commit_prepared_rejects_intervening_import_and_invalid_compound_leaves_zero_mutation() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(91);
        let n1 = entity(910);
        let n2 = entity(911);
        let mut eng_a = make_engine(codec, doc, PeerId(10), 1);
        let mut eng_b = make_engine(codec, doc, PeerId(20), 1);

        let origin_a = origin(doc, actor_id(1), PeerId(10), 1);
        let origin_b = origin(doc, actor_id(2), PeerId(20), 2);

        // 1. Invalid Compound([valid_op, invalid_op]) must fail BEFORE mutating live state.
        let before_invalid = eng_a.project().unwrap().canonical_digest();
        let before_stamp = eng_a.stamp();
        let bad_compound = Intent::Compound(vec![
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
            Intent::TextDelete {
                target: n1,
                pos: 0,
                len: 99,
            },
        ]);
        assert!(matches!(
            eng_a.transact(origin_a, bad_compound),
            Err(CollabError::InvalidIntent {
                code: IntentErrorCode::OutOfBounds
            })
        ));
        assert_eq!(eng_a.project().unwrap().canonical_digest(), before_invalid);
        assert_eq!(eng_a.stamp(), before_stamp);

        // 2. Prepare a valid edit on eng_a, then import a remote edit from eng_b BEFORE commit.
        let prepared = eng_a
            .prepare_transact(
                origin_a,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .expect("prepare valid create");

        let remote_batch = eng_b
            .transact(
                origin_b,
                Intent::CreateNode {
                    id: n2,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        eng_a.import(&remote_batch.raw).unwrap();
        let digest_after_remote = eng_a.project().unwrap().canonical_digest();

        // Committing the stale prepared transaction MUST fail closed with MissingBase
        // and leave live state untouched (only n2 exists, not n1).
        assert_eq!(
            eng_a.commit_prepared(prepared),
            Err(CollabError::MissingBase)
        );
        assert_eq!(
            eng_a.project().unwrap().canonical_digest(),
            digest_after_remote
        );
        assert!(!eng_a.project().unwrap().nodes.contains_key(&n1));
        assert!(eng_a.project().unwrap().nodes.contains_key(&n2));
    }
}

#[test]
fn yrs_import_and_restore_reject_hostile_varuint_oom_payloads_before_allocation() {
    use maktab_protocol::collab::CorruptInputCode;

    let doc = doc_id(92);
    let mut eng = make_engine(Codec::YrsV1, doc, PeerId(10), 1);

    // Exact libFuzzer OOM crash artifact `oom-d9927d2fdc50d35a6aa649b7912c0ccb74cf804c`.
    for hostile in [
        &[0x8eu8, 0x99, 0x8d, 0x34][..],
        &[0xff, 0xff, 0xff, 0xff, 0x0f],
        &[0x01, 0xff, 0xff, 0xff, 0xff, 0x07],
        &[0x00, 0xff, 0xff, 0xff, 0xff, 0x07],
        &[0x00, 0x01, 0x01, 0xff, 0xff, 0xff, 0xff, 0x07],
    ] {
        assert_eq!(
            eng.import(hostile),
            Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidUpdateBytes
            })
        );
        // Hostile StateVector bytes passed to `delta()` must also fail closed without OOM.
        let bad_stamp = Stamp {
            codec: Codec::YrsV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            vector: hostile.to_vec(),
            frontier: hostile.to_vec(),
        };
        assert_eq!(eng.delta(&bad_stamp), Err(CollabError::MissingBase));
    }
}

#[test]
fn bilingual_messages_and_shortcuts_cover_en_ltr_and_ar_rtl() {
    for msg in CollabMessage::ALL {
        let en = msg.text(Locale::En);
        let ar = msg.text(Locale::Ar);
        assert!(!en.is_empty() && !ar.is_empty());
        assert_ne!(en, ar);
        assert!(en.is_ascii(), "{msg:?} EN must be ASCII");
        assert!(
            ar.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
            "{msg:?} AR must contain Arabic script"
        );
        assert!(!en.contains('{') && !ar.contains('{'));
    }
    for shortcut in CollabShortcut::ALL {
        assert!(shortcut.label(Locale::En).is_ascii());
        assert!(shortcut
            .label(Locale::Ar)
            .chars()
            .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)));
        assert!(!shortcut.keys_windows_linux().is_empty());
        assert!(!shortcut.keys_apple().is_empty());
    }
}

#[test]
fn loro_remote_create_emits_non_empty_applied_effects() {
    let doc = doc_id(93);
    let n1 = entity(930);
    let mut writer = make_engine(Codec::LoroV1, doc, PeerId(10), 1);
    let mut reader = make_engine(Codec::LoroV1, doc, PeerId(20), 1);

    let batch = writer
        .transact(
            origin(doc, actor_id(1), PeerId(10), 1),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();

    let applied = reader.import(&batch.raw).unwrap();
    assert!(
        !applied.effects.is_empty(),
        "Loro remote create must emit non-empty Applied.effects synchronously"
    );
    assert_eq!(applied.changed, vec![n1]);
    assert_eq!(
        applied.effects.effects,
        vec![Effect {
            entity: n1,
            kind: EffectKind::NodeCreate,
            field: None,
            shadowed: false,
        }]
    );
}

#[test]
fn commit_prepared_rejects_tampered_prepared_batch_without_mutating_live_state() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(94);
        let n1 = entity(940);
        let mut eng = make_engine(codec, doc, PeerId(10), 1);
        let orig = origin(doc, actor_id(1), PeerId(10), 1);
        let before_digest = eng.project().unwrap().canonical_digest();
        let before_stamp = eng.stamp();

        let mut tampered_clock = eng
            .prepare_transact(
                orig,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        tampered_clock.post_engine_clock += 99;
        assert_eq!(
            eng.commit_prepared(tampered_clock),
            Err(CollabError::MissingBase),
            "tampered clock must fail closed before mutating live state on {codec:?}"
        );
        assert_eq!(eng.project().unwrap().canonical_digest(), before_digest);
        assert_eq!(eng.stamp(), before_stamp);
        assert!(!eng.project().unwrap().nodes.contains_key(&n1));

        // A valid follow-up transact must succeed cleanly with zero leftover mutation.
        eng.transact(
            origin(doc, actor_id(1), PeerId(10), 2),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .expect("clean retry after rejected tampered commit");
        assert!(eng.project().unwrap().nodes.contains_key(&n1));
    }
}

/// Test-only projection-diff oracle following the root-only subtree-delete contract
/// (matching both `LoroEngine` and `YrsEngine`).
///
/// For surviving same-parent siblings, let `M` be the reported `NodeMove` set and `I` be the
/// set of nodes moved by the batch's intent (`intended_moves`). `M` is valid iff:
/// 1. `M` covers every relative-order change (removing `M` from `before_seq` and `after_seq`
///    leaves the remaining surviving siblings in identical relative order),
/// 2. `M ⊆ I` (no untouched bystander sibling may be reported as moved), and
/// 3. every node in `M` actually changed its relative position among surviving siblings
///    (`before_pos[id] != after_pos[id]`).
fn assert_visible_effects_match_oracle(
    label: &str,
    codec: Codec,
    before: &SemanticDoc,
    after: &SemanticDoc,
    visible: &[(EntityId, EffectKind)],
    intended_moves: &[EntityId],
) {
    let mut expected_other: BTreeSet<(EntityId, EffectKind)> = BTreeSet::new();
    let intended_set: BTreeSet<EntityId> = intended_moves.iter().copied().collect();
    let deleted_nodes: BTreeSet<EntityId> = before
        .nodes
        .keys()
        .copied()
        .filter(|id| !after.nodes.contains_key(id))
        .collect();

    let mut surviving_parent_of: BTreeMap<EntityId, Option<EntityId>> = BTreeMap::new();
    let mut surviving_by_parent: BTreeMap<Option<EntityId>, Vec<EntityId>> = BTreeMap::new();
    for &id in before.nodes.keys().chain(after.nodes.keys()) {
        match (before.nodes.get(&id), after.nodes.get(&id)) {
            (None, Some(_)) => {
                expected_other.insert((id, EffectKind::NodeCreate));
            }
            (Some(b), None) => {
                if !b.parent.is_some_and(|p| deleted_nodes.contains(&p)) {
                    expected_other.insert((id, EffectKind::NodeDelete));
                }
            }
            (Some(b), Some(a)) => {
                if b.parent != a.parent {
                    expected_other.insert((id, EffectKind::NodeMove));
                } else {
                    surviving_parent_of.insert(id, b.parent);
                    surviving_by_parent.entry(b.parent).or_default().push(id);
                }
                if b.attrs != a.attrs {
                    expected_other.insert((id, EffectKind::AttrWrite));
                }
            }
            (None, None) => {}
        }
    }

    for &id in before.texts.keys().chain(after.texts.keys()) {
        let b_runs = before
            .texts
            .get(&id)
            .map(|r| coalesce_runs(r))
            .unwrap_or_default();
        let a_runs = after
            .texts
            .get(&id)
            .map(|r| coalesce_runs(r))
            .unwrap_or_default();
        if b_runs != a_runs {
            expected_other.insert((id, EffectKind::TextEdit));
        }
    }

    for &id in before.lists.keys().chain(after.lists.keys()) {
        let b_items = before.lists.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        let a_items = after.lists.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        if b_items != a_items {
            expected_other.insert((id, EffectKind::ListEdit));
        }
    }

    let mut actual_other: BTreeSet<(EntityId, EffectKind)> = BTreeSet::new();
    let mut actual_same_parent_moves: BTreeMap<Option<EntityId>, BTreeSet<EntityId>> =
        BTreeMap::new();
    for &(id, kind) in visible {
        if kind == EffectKind::NodeMove {
            if let Some(&parent) = surviving_parent_of.get(&id) {
                actual_same_parent_moves
                    .entry(parent)
                    .or_default()
                    .insert(id);
                continue;
            }
        }
        actual_other.insert((id, kind));
    }

    assert_eq!(
        actual_other, expected_other,
        "[{label}] {codec:?} visible non-same-parent effects diverged from projection-diff oracle"
    );

    for (parent, mut ids) in surviving_by_parent {
        ids.sort();
        ids.dedup();
        let reported = actual_same_parent_moves.remove(&parent).unwrap_or_default();
        if ids.len() <= 1 {
            assert!(
                reported.is_empty(),
                "[{label}] {codec:?} single surviving sibling under {parent:?} cannot emit NodeMove: {reported:?}"
            );
            continue;
        }
        let mut before_seq = ids.clone();
        before_seq.sort_by_key(|id| (before.nodes[id].order, *id));
        let mut after_seq = ids;
        after_seq.sort_by_key(|id| (after.nodes[id].order, *id));

        // 1. M covers every relative-order change among surviving siblings.
        let before_untouched: Vec<EntityId> = before_seq
            .iter()
            .copied()
            .filter(|id| !reported.contains(id))
            .collect();
        let after_untouched: Vec<EntityId> = after_seq
            .iter()
            .copied()
            .filter(|id| !reported.contains(id))
            .collect();
        assert_eq!(
            before_untouched, after_untouched,
            "[{label}] {codec:?} untouched surviving siblings under {parent:?} changed relative order without NodeMove"
        );

        // 2. M ⊆ nodes moved by the batch's intent.
        for &id in &reported {
            assert!(
                intended_set.contains(&id),
                "[{label}] {codec:?} reported same-parent NodeMove for {id:?} not in intended_moves ({intended_set:?})"
            );
        }

        // 3. Every node in M actually changed its relative position among surviving siblings.
        let before_pos: BTreeMap<EntityId, usize> = before_seq
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();
        let after_pos: BTreeMap<EntityId, usize> = after_seq
            .iter()
            .enumerate()
            .map(|(idx, &id)| (id, idx))
            .collect();
        for &id in &reported {
            assert_ne!(
                before_pos[&id], after_pos[&id],
                "[{label}] {codec:?} reported same-parent NodeMove for {id:?} whose position among surviving siblings did not change"
            );
        }
    }
    assert!(actual_same_parent_moves.is_empty());
}

fn sorted_effects(applied: &Applied) -> Vec<(EntityId, EffectKind, bool)> {
    let mut set: BTreeSet<(EntityId, EffectKind, bool)> = BTreeSet::new();
    for e in &applied.effects.effects {
        set.insert((e.entity, e.kind, e.shadowed));
    }
    set.into_iter().collect()
}

fn sorted_visible_effects(applied: &Applied) -> Vec<(EntityId, EffectKind)> {
    let mut set: BTreeSet<(EntityId, EffectKind)> = BTreeSet::new();
    for e in &applied.effects.effects {
        if !e.shadowed {
            set.insert((e.entity, e.kind));
        }
    }
    set.into_iter().collect()
}

fn import_and_check_oracle(
    label: &str,
    codec: Codec,
    reader: &mut dyn CollabEngine,
    raw: &[u8],
    intended_moves: &[EntityId],
) -> Vec<(EntityId, EffectKind, bool)> {
    let before = reader.project().unwrap();
    let applied = reader.import(raw).unwrap();
    let after = reader.project().unwrap();
    let visible = sorted_visible_effects(&applied);
    assert_visible_effects_match_oracle(label, codec, &before, &after, &visible, intended_moves);
    sorted_effects(&applied)
}

#[test]
fn cross_codec_import_effects_match_between_loro_and_yrs_and_projection_oracle() {
    struct StepRecord {
        label: &'static str,
        effects: Vec<(EntityId, EffectKind, bool)>,
        digest: Digest,
    }
    type ScenarioFn = fn(Codec) -> Vec<StepRecord>;

    fn step(
        label: &'static str,
        effects: Vec<(EntityId, EffectKind, bool)>,
        digest: Digest,
    ) -> StepRecord {
        StepRecord {
            label,
            effects,
            digest,
        }
    }

    fn run_create_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(200);
        let n1 = entity(2001);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o1 = origin(doc, actor_id(1), PeerId(10), 1);
        let b1 = a
            .transact(
                o1,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::from([(String::from("k"), String::from("v"))]),
                },
            )
            .unwrap();
        let e1 = import_and_check_oracle("create", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(2),
                ..o1
            })
            .unwrap();
        let eu = import_and_check_oracle("create_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(3),
                ..o1
            })
            .unwrap();
        let er = import_and_check_oracle("create_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("create", e1, d1),
            step("create_undo", eu, du),
            step("create_redo", er, dr),
        ]
    }

    fn run_attr_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(201);
        let n1 = entity(2011);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);
        let setup = a
            .transact(
                o0,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        b.import(&setup.raw).unwrap();

        let b1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 2),
                Intent::SetAttr {
                    id: n1,
                    key: String::from("status"),
                    value: Some(String::from("final")),
                },
            )
            .unwrap();
        let e1 = import_and_check_oracle("attr", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(3),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("attr_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(4),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("attr_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("attr", e1, d1),
            step("attr_undo", eu, du),
            step("attr_redo", er, dr),
        ]
    }

    fn run_move_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(202);
        let p1 = entity(2021);
        let n1 = entity(2022);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);
        for (idx, id) in [p1, n1].into_iter().enumerate() {
            let s = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), idx as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent: None,
                        index: Some(idx as u32),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            b.import(&s.raw).unwrap();
        }

        let b1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::MoveNode {
                    id: n1,
                    new_parent: Some(p1),
                    index: Some(0),
                },
            )
            .unwrap();
        let e1 = import_and_check_oracle("move", codec, b.as_mut(), &b1.raw, &[n1]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(11),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("move_undo", codec, b.as_mut(), &bu.raw, &[n1]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(12),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("move_redo", codec, b.as_mut(), &br.raw, &[n1]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("move", e1, d1),
            step("move_undo", eu, du),
            step("move_redo", er, dr),
        ]
    }

    fn run_delete_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(203);
        let n1 = entity(2031);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);
        let s = a
            .transact(
                o0,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        b.import(&s.raw).unwrap();

        let b1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 2),
                Intent::DeleteNode { id: n1 },
            )
            .unwrap();
        let e1 = import_and_check_oracle("delete", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(3),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("delete_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(4),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("delete_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("delete", e1, d1),
            step("delete_undo", eu, du),
            step("delete_redo", er, dr),
        ]
    }

    fn run_text_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(204);
        let n1 = entity(2041);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);
        let s = a
            .transact(
                o0,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        b.import(&s.raw).unwrap();

        let b1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 2),
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("hello"),
                },
            )
            .unwrap();
        let e1 = import_and_check_oracle("text", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(3),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("text_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(4),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("text_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("text", e1, d1),
            step("text_undo", eu, du),
            step("text_redo", er, dr),
        ]
    }

    fn run_list_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(205);
        let list_id = entity(2051);
        let item_id = entity(2052);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);

        let b1 = a
            .transact(
                o0,
                Intent::ListInsert {
                    list_id,
                    index: 0,
                    item_id,
                    value: String::from("sheet-1"),
                },
            )
            .unwrap();
        let e1 = import_and_check_oracle("list", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(2),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("list_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(3),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("list_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("list", e1, d1),
            step("list_undo", eu, du),
            step("list_redo", er, dr),
        ]
    }

    fn run_subtree_delete_undo_redo(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(206);
        let parent = entity(2061);
        let child = entity(2062);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);
        let s1 = a
            .transact(
                o0,
                Intent::CreateNode {
                    id: parent,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("section"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let s2 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 2),
                Intent::CreateNode {
                    id: child,
                    parent: Some(parent),
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        b.import(&s1.raw).unwrap();
        b.import(&s2.raw).unwrap();

        let b1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 3),
                Intent::DeleteNode { id: parent },
            )
            .unwrap();
        let e1 = import_and_check_oracle("subtree_delete", codec, b.as_mut(), &b1.raw, &[]);
        let d1 = b.project().unwrap().canonical_digest();

        let bu = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(4),
                ..o0
            })
            .unwrap();
        let eu = import_and_check_oracle("subtree_delete_undo", codec, b.as_mut(), &bu.raw, &[]);
        let du = b.project().unwrap().canonical_digest();

        let br = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(5),
                ..o0
            })
            .unwrap();
        let er = import_and_check_oracle("subtree_delete_redo", codec, b.as_mut(), &br.raw, &[]);
        let dr = b.project().unwrap().canonical_digest();

        vec![
            step("subtree_delete", e1, d1),
            step("subtree_delete_undo", eu, du),
            step("subtree_delete_redo", er, dr),
        ]
    }

    fn run_move_roundtrip_x_to_q_to_x_in_one_import(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(213);
        let p = entity(2131);
        let q = entity(2132);
        let x = entity(2133);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        for (i, (id, parent, idx)) in [(p, None, 0u32), (q, None, 1u32), (x, Some(p), 0u32)]
            .into_iter()
            .enumerate()
        {
            let s = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), i as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent,
                        index: Some(idx),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            b.import(&s.raw).unwrap();
        }

        let roundtrip = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::Compound(vec![
                    Intent::MoveNode {
                        id: x,
                        new_parent: Some(q),
                        index: Some(0),
                    },
                    Intent::MoveNode {
                        id: x,
                        new_parent: Some(p),
                        index: Some(0),
                    },
                ]),
            )
            .unwrap();
        let e_rt = import_and_check_oracle(
            "roundtrip_x_q_x_one_import",
            codec,
            b.as_mut(),
            &roundtrip.raw,
            &[x],
        );
        let d_rt = b.project().unwrap().canonical_digest();
        assert_eq!(
            e_rt,
            vec![(x, EffectKind::NodeMove, true)],
            "X->Q->X round-trip in one import must be shadowed, not visible, on {codec:?}"
        );
        vec![step("roundtrip_x_q_x_one_import", e_rt, d_rt)]
    }

    fn run_delete_earlier_sibling_does_not_move_later_sibling(codec: Codec) -> Vec<StepRecord> {
        let doc = doc_id(214);
        let p = entity(2141);
        let q = entity(2142);
        let s1 = entity(2143);
        let s2 = entity(2144);
        let s3 = entity(2145);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        for (i, (id, parent, idx)) in [
            (p, None, 0u32),
            (q, None, 1u32),
            (s1, Some(p), 0u32),
            (s2, Some(p), 1u32),
            (s3, Some(p), 2u32),
        ]
        .into_iter()
        .enumerate()
        {
            let s = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), i as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent,
                        index: Some(idx),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            b.import(&s.raw).unwrap();
        }

        // Deleting `s1` shifts `s2`/`s3` indices from 1,2 -> 0,1, which must NOT emit NodeMove.
        let del_s1 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::DeleteNode { id: s1 },
            )
            .unwrap();
        let e_del = import_and_check_oracle(
            "delete_earlier_sibling",
            codec,
            b.as_mut(),
            &del_s1.raw,
            &[],
        );
        let d_del = b.project().unwrap().canonical_digest();
        assert_eq!(e_del, vec![(s1, EffectKind::NodeDelete, false)]);

        // Move `s3` out to `q`, delete earlier sibling `s2`, and move `s3` back to `(p, 0)`
        // in ONE batch: `s3` kept its relative position among surviving siblings, so only `s2`
        // is visibly deleted and `s3` is a shadowed move.
        let combo = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 11),
                Intent::Compound(vec![
                    Intent::MoveNode {
                        id: s3,
                        new_parent: Some(q),
                        index: Some(0),
                    },
                    Intent::DeleteNode { id: s2 },
                    Intent::MoveNode {
                        id: s3,
                        new_parent: Some(p),
                        index: Some(0),
                    },
                ]),
            )
            .unwrap();
        let e_combo = import_and_check_oracle(
            "delete_earlier_sibling_with_roundtrip",
            codec,
            b.as_mut(),
            &combo.raw,
            &[s3],
        );
        let d_combo = b.project().unwrap().canonical_digest();
        assert_eq!(
            e_combo,
            vec![
                (s2, EffectKind::NodeDelete, false),
                (s3, EffectKind::NodeMove, true),
            ]
        );

        vec![
            step("delete_earlier_sibling", e_del, d_del),
            step("delete_earlier_sibling_with_roundtrip", e_combo, d_combo),
        ]
    }

    fn run_move_node_to_front(codec: Codec) -> Vec<StepRecord> {
        // Exercises moving a node to the front of both a 2-sibling list (`[S1, S2] -> [S2, S1]`)
        // and a 3-sibling list (`[S1, S2, S3] -> [S2, S1, S3]` and `[S1, S2, S3] -> [S3, S1, S2]`),
        // plus undo/redo. Only the moved node may emit `NodeMove`.
        let doc = doc_id(215);
        let p = entity(2151);
        let s1 = entity(2152);
        let s2 = entity(2153);
        let s3 = entity(2154);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);

        for (i, (id, parent, idx)) in [(p, None, 0u32), (s1, Some(p), 0u32), (s2, Some(p), 1u32)]
            .into_iter()
            .enumerate()
        {
            let s = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), i as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent,
                        index: Some(idx),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            b.import(&s.raw).unwrap();
        }

        // 1. 2-sibling move to front: `[S1, S2] -> [S2, S1]`.
        let m2_front = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::MoveNode {
                    id: s2,
                    new_parent: Some(p),
                    index: Some(0),
                },
            )
            .unwrap();
        let e_m2 = import_and_check_oracle(
            "move_s2_to_front_of_2",
            codec,
            b.as_mut(),
            &m2_front.raw,
            &[s2],
        );
        let d_m2 = b.project().unwrap().canonical_digest();
        assert_eq!(e_m2, vec![(s2, EffectKind::NodeMove, false)]);

        let u_m2 = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(11),
                ..o0
            })
            .unwrap();
        let e_u2 = import_and_check_oracle(
            "undo_move_s2_to_front_of_2",
            codec,
            b.as_mut(),
            &u_m2.raw,
            &[s2],
        );
        let d_u2 = b.project().unwrap().canonical_digest();
        assert_eq!(e_u2, vec![(s2, EffectKind::NodeMove, false)]);

        // 2. Add S3 -> `[S1, S2, S3]`, then move S2 to front (`[S2, S1, S3]`) and undo.
        let c_s3 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 12),
                Intent::CreateNode {
                    id: s3,
                    parent: Some(p),
                    index: Some(2),
                    node_kind: String::from("section"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        b.import(&c_s3.raw).unwrap();

        let m2_of_3 = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 13),
                Intent::MoveNode {
                    id: s2,
                    new_parent: Some(p),
                    index: Some(0),
                },
            )
            .unwrap();
        let e_m2_3 = import_and_check_oracle(
            "move_s2_to_front_of_3",
            codec,
            b.as_mut(),
            &m2_of_3.raw,
            &[s2],
        );
        let d_m2_3 = b.project().unwrap().canonical_digest();
        assert_eq!(e_m2_3, vec![(s2, EffectKind::NodeMove, false)]);

        let u_m2_3 = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(14),
                ..o0
            })
            .unwrap();
        let e_u2_3 = import_and_check_oracle(
            "undo_move_s2_to_front_of_3",
            codec,
            b.as_mut(),
            &u_m2_3.raw,
            &[s2],
        );
        let d_u2_3 = b.project().unwrap().canonical_digest();
        assert_eq!(e_u2_3, vec![(s2, EffectKind::NodeMove, false)]);

        // 3. Move S3 to front (`[S3, S1, S2]`), undo (`[S1, S2, S3]`), redo (`[S3, S1, S2]`).
        let m3_front = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 15),
                Intent::MoveNode {
                    id: s3,
                    new_parent: Some(p),
                    index: Some(0),
                },
            )
            .unwrap();
        let e_m3 = import_and_check_oracle(
            "move_s3_to_front_of_3",
            codec,
            b.as_mut(),
            &m3_front.raw,
            &[s3],
        );
        let d_m3 = b.project().unwrap().canonical_digest();
        assert_eq!(e_m3, vec![(s3, EffectKind::NodeMove, false)]);

        let u_m3 = a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(16),
                ..o0
            })
            .unwrap();
        let e_u3 = import_and_check_oracle(
            "undo_move_s3_to_front_of_3",
            codec,
            b.as_mut(),
            &u_m3.raw,
            &[s3],
        );
        let d_u3 = b.project().unwrap().canonical_digest();
        assert_eq!(e_u3, vec![(s3, EffectKind::NodeMove, false)]);

        let r_m3 = a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(17),
                ..o0
            })
            .unwrap();
        let e_r3 = import_and_check_oracle(
            "redo_move_s3_to_front_of_3",
            codec,
            b.as_mut(),
            &r_m3.raw,
            &[s3],
        );
        let d_r3 = b.project().unwrap().canonical_digest();
        assert_eq!(e_r3, vec![(s3, EffectKind::NodeMove, false)]);

        vec![
            step("move_s2_to_front_of_2", e_m2, d_m2),
            step("undo_move_s2_to_front_of_2", e_u2, d_u2),
            step("move_s2_to_front_of_3", e_m2_3, d_m2_3),
            step("undo_move_s2_to_front_of_3", e_u2_3, d_u2_3),
            step("move_s3_to_front_of_3", e_m3, d_m3),
            step("undo_move_s3_to_front_of_3", e_u3, d_u3),
            step("redo_move_s3_to_front_of_3", e_r3, d_r3),
        ]
    }

    fn run_two_sibling_moves_in_one_import(codec: Codec) -> Vec<StepRecord> {
        // `[A, B, C]` -> move A to end, move B to end in ONE compound import -> `[C, A, B]`.
        // Both engines report `{A, B}` (and NEVER untouched `C`), and undo/redo match identically.
        let doc = doc_id(216);
        let p = entity(2161);
        let n_a = entity(2162);
        let n_b = entity(2163);
        let n_c = entity(2164);
        let mut peer_a = make_engine(codec, doc, PeerId(10), 1);
        let mut peer_b = make_engine(codec, doc, PeerId(20), 1);
        let o0 = origin(doc, actor_id(1), PeerId(10), 1);

        for (i, (id, parent, idx)) in [
            (p, None, 0u32),
            (n_a, Some(p), 0u32),
            (n_b, Some(p), 1u32),
            (n_c, Some(p), 2u32),
        ]
        .into_iter()
        .enumerate()
        {
            let s = peer_a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), i as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent,
                        index: Some(idx),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            peer_b.import(&s.raw).unwrap();
        }

        let move_ab = peer_a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::Compound(vec![
                    Intent::MoveNode {
                        id: n_a,
                        new_parent: Some(p),
                        index: None,
                    },
                    Intent::MoveNode {
                        id: n_b,
                        new_parent: Some(p),
                        index: None,
                    },
                ]),
            )
            .unwrap();
        let e_fwd = import_and_check_oracle(
            "two_sibling_moves_a_and_b_to_end",
            codec,
            peer_b.as_mut(),
            &move_ab.raw,
            &[n_a, n_b],
        );
        let proj_fwd = peer_b.project().unwrap();
        let mut order_fwd: Vec<(u32, EntityId)> = [n_a, n_b, n_c]
            .into_iter()
            .map(|id| (proj_fwd.nodes[&id].order, id))
            .collect();
        order_fwd.sort();
        assert_eq!(
            order_fwd.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
            vec![n_c, n_a, n_b],
            "projected order after moving A and B to end must be [C, A, B] on {codec:?}"
        );
        assert_eq!(
            e_fwd,
            vec![
                (n_a, EffectKind::NodeMove, false),
                (n_b, EffectKind::NodeMove, false),
            ]
        );
        let d_fwd = proj_fwd.canonical_digest();

        let undo_ab = peer_a
            .undo(LocalOrigin {
                source: ActionSource::Undo,
                action_group: Uuid::from_u128(11),
                ..o0
            })
            .unwrap();
        let e_undo = import_and_check_oracle(
            "undo_two_sibling_moves_a_and_b",
            codec,
            peer_b.as_mut(),
            &undo_ab.raw,
            &[n_a, n_b],
        );
        assert_eq!(
            e_undo,
            vec![
                (n_a, EffectKind::NodeMove, false),
                (n_b, EffectKind::NodeMove, false),
            ]
        );
        let d_undo = peer_b.project().unwrap().canonical_digest();

        let redo_ab = peer_a
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(12),
                ..o0
            })
            .unwrap();
        let e_redo = import_and_check_oracle(
            "redo_two_sibling_moves_a_and_b",
            codec,
            peer_b.as_mut(),
            &redo_ab.raw,
            &[n_a, n_b],
        );
        assert_eq!(
            e_redo,
            vec![
                (n_a, EffectKind::NodeMove, false),
                (n_b, EffectKind::NodeMove, false),
            ]
        );
        let d_redo = peer_b.project().unwrap().canonical_digest();

        vec![
            step("two_sibling_moves_a_and_b_to_end", e_fwd, d_fwd),
            step("undo_two_sibling_moves_a_and_b", e_undo, d_undo),
            step("redo_two_sibling_moves_a_and_b", e_redo, d_redo),
        ]
    }

    // Shared semantic fixtures (sequential / non-conflicting histories) MUST match across codecs
    // and match the projection-diff oracle on every step (S05-01 §2).
    let scenarios: &[(&str, ScenarioFn)] = &[
        ("create_undo_redo", run_create_undo_redo),
        ("attr_undo_redo", run_attr_undo_redo),
        ("move_undo_redo", run_move_undo_redo),
        ("delete_undo_redo", run_delete_undo_redo),
        ("text_undo_redo", run_text_undo_redo),
        ("list_undo_redo", run_list_undo_redo),
        ("subtree_delete_undo_redo", run_subtree_delete_undo_redo),
        (
            "move_roundtrip_x_to_q_to_x_in_one_import",
            run_move_roundtrip_x_to_q_to_x_in_one_import,
        ),
        (
            "delete_earlier_sibling_does_not_move_later_sibling",
            run_delete_earlier_sibling_does_not_move_later_sibling,
        ),
        ("move_node_to_front", run_move_node_to_front),
        (
            "two_sibling_moves_in_one_import",
            run_two_sibling_moves_in_one_import,
        ),
    ];

    for &(name, scenario) in scenarios {
        let loro_steps = scenario(Codec::LoroV1);
        let yrs_steps = scenario(Codec::YrsV1);
        assert_eq!(loro_steps.len(), yrs_steps.len(), "scenario {name}");
        for (l, y) in loro_steps.into_iter().zip(yrs_steps) {
            assert_eq!(l.label, y.label);
            assert_eq!(
                l.effects, y.effects,
                "scenario {name}/{}: Loro and Yrs (entity, kind, shadowed) effects must match",
                l.label
            );
            assert_eq!(
                l.digest, y.digest,
                "scenario {name}/{}: Loro and Yrs projections must match",
                l.label
            );
        }
    }
}

/// Per-engine convergence + projection-diff oracle tests for concurrent cycles and concurrent
/// moves (S05-01 §2: each codec must converge across its own replicas in every import order and
/// match the projection-diff oracle without requiring cross-codec equality on concurrent conflicts).
#[test]
fn per_engine_concurrent_moves_and_cycles_converge_and_match_oracle() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        // 1. Concurrent cycle at root (A->B vs B->A): both import orders converge cleanly.
        {
            let doc = doc_id(207);
            let n_a = entity(2071);
            let n_b = entity(2072);
            let mut p10 = make_engine(codec, doc, PeerId(10), 1);
            let mut p20 = make_engine(codec, doc, PeerId(20), 1);
            for (idx, id) in [n_a, n_b].into_iter().enumerate() {
                let s = p10
                    .transact(
                        origin(doc, actor_id(1), PeerId(10), idx as u128 + 1),
                        Intent::CreateNode {
                            id,
                            parent: None,
                            index: Some(idx as u32),
                            node_kind: String::from("section"),
                            attrs: BTreeMap::new(),
                        },
                    )
                    .unwrap();
                p20.import(&s.raw).unwrap();
            }

            let move_a_under_b = p10
                .transact(
                    origin(doc, actor_id(1), PeerId(10), 10),
                    Intent::MoveNode {
                        id: n_a,
                        new_parent: Some(n_b),
                        index: Some(0),
                    },
                )
                .unwrap();
            let move_b_under_a = p20
                .transact(
                    origin(doc, actor_id(2), PeerId(20), 11),
                    Intent::MoveNode {
                        id: n_b,
                        new_parent: Some(n_a),
                        index: Some(0),
                    },
                )
                .unwrap();

            let _ = import_and_check_oracle(
                "cycle_winner_imports_loser",
                codec,
                p10.as_mut(),
                &move_b_under_a.raw,
                &[n_b],
            );
            let _ = import_and_check_oracle(
                "cycle_loser_imports_winner",
                codec,
                p20.as_mut(),
                &move_a_under_b.raw,
                &[n_a],
            );
            assert_eq!(
                p10.project().unwrap().canonical_digest(),
                p20.project().unwrap().canonical_digest(),
                "root concurrent cycle must converge across replicas on {codec:?}"
            );
        }

        // 2. Concurrent losing move of the same node: losing move is shadowed, both orders converge.
        {
            let doc = doc_id(208);
            let p1 = entity(2081);
            let p2 = entity(2082);
            let n1 = entity(2083);
            let mut peer10 = make_engine(codec, doc, PeerId(10), 1);
            let mut peer20 = make_engine(codec, doc, PeerId(20), 1);
            for (idx, id) in [p1, p2, n1].into_iter().enumerate() {
                let s = peer10
                    .transact(
                        origin(doc, actor_id(1), PeerId(10), idx as u128 + 1),
                        Intent::CreateNode {
                            id,
                            parent: None,
                            index: Some(idx as u32),
                            node_kind: String::from("section"),
                            attrs: BTreeMap::new(),
                        },
                    )
                    .unwrap();
                peer20.import(&s.raw).unwrap();
            }

            let move_10 = peer10
                .transact(
                    origin(doc, actor_id(1), PeerId(10), 10),
                    Intent::MoveNode {
                        id: n1,
                        new_parent: Some(p1),
                        index: Some(0),
                    },
                )
                .unwrap();
            let move_20 = peer20
                .transact(
                    origin(doc, actor_id(2), PeerId(20), 11),
                    Intent::MoveNode {
                        id: n1,
                        new_parent: Some(p2),
                        index: Some(0),
                    },
                )
                .unwrap();

            let e_shadowed = import_and_check_oracle(
                "losing_move_imported_by_winner",
                codec,
                peer20.as_mut(),
                &move_10.raw,
                &[n1],
            );
            assert_eq!(
                e_shadowed,
                vec![(n1, EffectKind::NodeMove, true)],
                "losing concurrent move must be reported as shadowed on {codec:?}"
            );
            let _ = import_and_check_oracle(
                "winning_move_imported_by_loser",
                codec,
                peer10.as_mut(),
                &move_20.raw,
                &[n1],
            );
            assert_eq!(
                peer10.project().unwrap().canonical_digest(),
                peer20.project().unwrap().canonical_digest(),
                "concurrent moves must converge across replicas on {codec:?}"
            );
        }

        // 3. Concurrent move under deleted parent + grandchild delete + revive (both orders).
        {
            let setup = |base_id: u128| {
                let doc = doc_id(base_id);
                let d = entity(base_id * 10 + 1);
                let x = entity(base_id * 10 + 2);
                let c = entity(base_id * 10 + 3);
                let g = entity(base_id * 10 + 4);
                let mut a = make_engine(codec, doc, PeerId(10), 1);
                let mut b = make_engine(codec, doc, PeerId(20), 1);
                let mut c_peer = make_engine(codec, doc, PeerId(30), 1);
                let items = [
                    (d, None, 0u32),
                    (x, None, 1u32),
                    (c, Some(x), 0u32),
                    (g, Some(c), 0u32),
                ];
                for (step_idx, (id, parent, idx)) in items.into_iter().enumerate() {
                    let batch = a
                        .transact(
                            origin(doc, actor_id(1), PeerId(10), step_idx as u128 + 1),
                            Intent::CreateNode {
                                id,
                                parent,
                                index: Some(idx),
                                node_kind: String::from("section"),
                                attrs: BTreeMap::new(),
                            },
                        )
                        .unwrap();
                    b.import(&batch.raw).unwrap();
                    c_peer.import(&batch.raw).unwrap();
                }
                (doc, d, x, c, g, a, b, c_peer)
            };

            // Order 1: B deletes D first, then imports A's concurrent move of X(C->G) under D,
            // then imports C's concurrent delete of grandchild G, then imports A's undo moving X back out.
            let (doc1, d1, x1, _c1, g1, mut a1, mut b1, mut c1_peer) = setup(209);
            let o_a1 = origin(doc1, actor_id(1), PeerId(10), 20);
            let del_d1 = b1
                .transact(
                    origin(doc1, actor_id(2), PeerId(20), 21),
                    Intent::DeleteNode { id: d1 },
                )
                .unwrap();
            let move_x1 = a1
                .transact(
                    o_a1,
                    Intent::MoveNode {
                        id: x1,
                        new_parent: Some(d1),
                        index: Some(0),
                    },
                )
                .unwrap();
            let del_g1 = c1_peer
                .transact(
                    origin(doc1, actor_id(3), PeerId(30), 22),
                    Intent::DeleteNode { id: g1 },
                )
                .unwrap();

            let _ = import_and_check_oracle(
                "order1_move_x_under_deleted_d",
                codec,
                b1.as_mut(),
                &move_x1.raw,
                &[x1],
            );
            let _ = import_and_check_oracle(
                "order1_delete_hidden_grandchild_g",
                codec,
                b1.as_mut(),
                &del_g1.raw,
                &[],
            );
            let undo_move_x1 = a1
                .undo(LocalOrigin {
                    source: ActionSource::Undo,
                    action_group: Uuid::from_u128(23),
                    ..o_a1
                })
                .unwrap();
            let _ = import_and_check_oracle(
                "order1_undo_move_x_revives_x_and_c_not_g",
                codec,
                b1.as_mut(),
                &undo_move_x1.raw,
                &[x1],
            );
            a1.import(&del_d1.raw).unwrap();
            a1.import(&del_g1.raw).unwrap();
            assert_eq!(
                a1.project().unwrap().canonical_digest(),
                b1.project().unwrap().canonical_digest(),
                "order1 move-under-deleted-parent must converge on {codec:?}"
            );

            // Order 2: A moves X(C->G) under D first, then imports B's concurrent delete of D,
            // then imports C's concurrent delete of grandchild G, then imports B's undo reviving D.
            let (doc2, d2, x2, _c2, g2, mut a2, mut b2, mut c2_peer) = setup(210);
            let o_b2 = origin(doc2, actor_id(2), PeerId(20), 31);
            let move_x2 = a2
                .transact(
                    origin(doc2, actor_id(1), PeerId(10), 30),
                    Intent::MoveNode {
                        id: x2,
                        new_parent: Some(d2),
                        index: Some(0),
                    },
                )
                .unwrap();
            let del_d2 = b2.transact(o_b2, Intent::DeleteNode { id: d2 }).unwrap();
            let del_g2 = c2_peer
                .transact(
                    origin(doc2, actor_id(3), PeerId(30), 32),
                    Intent::DeleteNode { id: g2 },
                )
                .unwrap();

            let _ = import_and_check_oracle(
                "order2_delete_d_hides_moved_subtree",
                codec,
                a2.as_mut(),
                &del_d2.raw,
                &[],
            );
            let _ = import_and_check_oracle(
                "order2_delete_hidden_grandchild_g",
                codec,
                a2.as_mut(),
                &del_g2.raw,
                &[],
            );
            let undo_del_d2 = b2
                .undo(LocalOrigin {
                    source: ActionSource::Undo,
                    action_group: Uuid::from_u128(33),
                    ..o_b2
                })
                .unwrap();
            let _ = import_and_check_oracle(
                "order2_undo_delete_d_revives_d_x_c_not_g",
                codec,
                a2.as_mut(),
                &undo_del_d2.raw,
                &[],
            );
            b2.import(&move_x2.raw).unwrap();
            b2.import(&del_g2.raw).unwrap();
            assert_eq!(
                a2.project().unwrap().canonical_digest(),
                b2.project().unwrap().canonical_digest(),
                "order2 move-under-deleted-parent must converge on {codec:?}"
            );
        }

        // 4. B starts under P (not root). Concurrent cycle A->B vs B->A skips B->A so B stays
        //    under P (never root), and moving A under X later does NOT resurrect skipped B->A.
        {
            let doc = doc_id(211);
            let p = entity(2111);
            let x = entity(2112);
            let a = entity(2113);
            let b = entity(2114);
            let mut p10 = make_engine(codec, doc, PeerId(10), 1);
            let mut p20 = make_engine(codec, doc, PeerId(20), 1);
            let setup = [
                (p, None, 0u32),
                (x, None, 1u32),
                (a, None, 2u32),
                (b, Some(p), 0u32),
            ];
            for (i, (id, parent, idx)) in setup.into_iter().enumerate() {
                let s = p10
                    .transact(
                        origin(doc, actor_id(1), PeerId(10), i as u128 + 1),
                        Intent::CreateNode {
                            id,
                            parent,
                            index: Some(idx),
                            node_kind: String::from("section"),
                            attrs: BTreeMap::new(),
                        },
                    )
                    .unwrap();
                p20.import(&s.raw).unwrap();
            }

            let move_a_under_b = p10
                .transact(
                    origin(doc, actor_id(1), PeerId(10), 10),
                    Intent::MoveNode {
                        id: a,
                        new_parent: Some(b),
                        index: Some(0),
                    },
                )
                .unwrap();
            let move_b_under_a = p20
                .transact(
                    origin(doc, actor_id(2), PeerId(20), 11),
                    Intent::MoveNode {
                        id: b,
                        new_parent: Some(a),
                        index: Some(0),
                    },
                )
                .unwrap();

            let _ = import_and_check_oracle(
                "cycle_under_p_winner_imports_loser",
                codec,
                p10.as_mut(),
                &move_b_under_a.raw,
                &[b],
            );
            let proj10 = p10.project().unwrap();
            assert_eq!(
                proj10.nodes.get(&b).and_then(|n| n.parent),
                Some(p),
                "skipped B->A must leave B under P on {codec:?}"
            );
            let _ = import_and_check_oracle(
                "cycle_under_p_loser_imports_winner",
                codec,
                p20.as_mut(),
                &move_a_under_b.raw,
                &[a],
            );
            assert_eq!(
                proj10.canonical_digest(),
                p20.project().unwrap().canonical_digest(),
                "cycle under parent P must converge on {codec:?}"
            );

            let move_a_under_x = p10
                .transact(
                    origin(doc, actor_id(1), PeerId(10), 12),
                    Intent::MoveNode {
                        id: a,
                        new_parent: Some(x),
                        index: Some(0),
                    },
                )
                .unwrap();
            let _ = import_and_check_oracle(
                "cycle_followup_move_a_under_x",
                codec,
                p20.as_mut(),
                &move_a_under_x.raw,
                &[a],
            );
            let proj20_after = p20.project().unwrap();
            assert_eq!(
                proj20_after.nodes.get(&b).and_then(|n| n.parent),
                Some(p),
                "moving A under X must NOT resurrect skipped B->A on {codec:?}"
            );
            assert_eq!(
                proj20_after.nodes.get(&a).and_then(|n| n.parent),
                Some(x),
                "A must now be under X on {codec:?}"
            );
            assert_eq!(
                proj20_after.canonical_digest(),
                p10.project().unwrap().canonical_digest(),
                "follow-up move after cycle must converge on {codec:?}"
            );
        }
    }
}

#[test]
fn undo_redo_across_permission_loss_and_multi_container_text_converges_without_divergence() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        for iter in 0..8u128 {
            let doc = doc_id(300 + iter);
            let n1 = entity(3000 + iter);
            let mut a = make_engine(codec, doc, PeerId(10), 1);
            let mut b = make_engine(codec, doc, PeerId(20), 1);
            let o1 = origin(doc, actor_id(1), PeerId(10), 1);

            let b_create = a
                .transact(
                    o1,
                    Intent::CreateNode {
                        id: n1,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                )
                .expect("create node");
            b.import(&b_create.raw).expect("replica import create");

            let b_text = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), 2),
                    Intent::TextInsert {
                        target: n1,
                        pos: 0,
                        text: String::from("مرحبا hello"),
                    },
                )
                .expect("insert text");
            b.import(&b_text.raw).expect("replica import text");

            let b_undo = a
                .undo(LocalOrigin {
                    source: ActionSource::Undo,
                    action_group: Uuid::from_u128(3),
                    ..o1
                })
                .expect("undo text");
            b.import(&b_undo.raw).expect("replica import undo");
            assert_eq!(
                a.project().unwrap().canonical_digest(),
                b.project().unwrap().canonical_digest(),
                "replica must match after undo on {codec:?} iter {iter}"
            );

            // Redo while downgraded to Viewer must fail with PermissionDenied without
            // disturbing undo_shadow or poisoning live state.
            let viewer_err = a
                .redo(LocalOrigin {
                    source: ActionSource::Redo,
                    action_group: Uuid::from_u128(4),
                    role: DocumentRole::Viewer,
                    ..o1
                })
                .expect_err("viewer redo must be rejected");
            assert_eq!(viewer_err, CollabError::PermissionDenied);

            // Redo once Editor again must apply the exact verified prepared update cleanly
            // (no MissingBase/DigestMismatch from multi-container HashMap order divergence).
            let b_redo = a
                .redo(LocalOrigin {
                    source: ActionSource::Redo,
                    action_group: Uuid::from_u128(5),
                    role: DocumentRole::Editor,
                    ..o1
                })
                .expect("redo once editor again");
            b.import(&b_redo.raw).expect("replica import redo");

            let proj_a = a.project().unwrap();
            let proj_b = b.project().unwrap();
            assert_eq!(
                proj_a.canonical_digest(),
                proj_b.canonical_digest(),
                "replica must match after redo on {codec:?} iter {iter}"
            );
            let text_a: String = proj_a
                .texts
                .get(&n1)
                .map(|runs| runs.iter().map(|r| r.text.as_str()).collect())
                .unwrap_or_default();
            assert_eq!(
                text_a, "مرحبا hello",
                "text restored after redo on {codec:?} iter {iter}"
            );
        }
    }
}

#[test]
fn noop_same_parent_move_emits_no_visible_effect_on_either_codec() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(350);
        let n1 = entity(3501);
        let n2 = entity(3502);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);
        for (idx, id) in [n1, n2].into_iter().enumerate() {
            let s = a
                .transact(
                    origin(doc, actor_id(1), PeerId(10), idx as u128 + 1),
                    Intent::CreateNode {
                        id,
                        parent: None,
                        index: Some(idx as u32),
                        node_kind: String::from("section"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            b.import(&s.raw).unwrap();
        }

        // Moving `n1` to its exact current `(None, 0)` position may rewrite its fractional
        // `order_key` in Yrs, but neither engine may emit a visible `NodeMove` effect.
        let noop_move = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 10),
                Intent::MoveNode {
                    id: n1,
                    new_parent: None,
                    index: Some(0),
                },
            )
            .unwrap();
        let before = b.project().unwrap();
        let applied = b.import(&noop_move.raw).unwrap();
        let after = b.project().unwrap();
        assert_eq!(before.canonical_digest(), after.canonical_digest());
        let visible = sorted_visible_effects(&applied);
        assert_visible_effects_match_oracle(
            "noop_same_parent_move",
            codec,
            &before,
            &after,
            &visible,
            &[n1],
        );
        assert!(
            visible.is_empty(),
            "expected zero visible effects for no-op move on {codec:?}"
        );
    }
}

#[test]
fn create_attr_delete_in_one_import_emits_no_visible_attr_write() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(351);
        let n1 = entity(3511);
        let mut a = make_engine(codec, doc, PeerId(10), 1);
        let mut b = make_engine(codec, doc, PeerId(20), 1);

        let batch = a
            .transact(
                origin(doc, actor_id(1), PeerId(10), 1),
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: n1,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                    Intent::SetAttr {
                        id: n1,
                        key: String::from("transient"),
                        value: Some(String::from("yes")),
                    },
                    Intent::DeleteNode { id: n1 },
                ]),
            )
            .unwrap();

        let before = b.project().unwrap();
        let applied = b.import(&batch.raw).unwrap();
        let after = b.project().unwrap();
        assert_eq!(before.canonical_digest(), after.canonical_digest());
        let visible = sorted_visible_effects(&applied);
        assert_visible_effects_match_oracle(
            "create_attr_delete_in_one_import",
            codec,
            &before,
            &after,
            &visible,
            &[],
        );
        assert!(
            visible.is_empty(),
            "create->attr->delete in one import must NOT leak visible AttrWrite on {codec:?}"
        );
    }
}

fn set_attr(id: EntityId, key: &str, value: &str) -> Intent {
    Intent::SetAttr {
        id,
        key: String::from(key),
        value: Some(String::from(value)),
    }
}

fn paragraph(id: EntityId, parent: Option<EntityId>, index: u32) -> Intent {
    Intent::CreateNode {
        id,
        parent,
        index: Some(index),
        node_kind: String::from("paragraph"),
        attrs: BTreeMap::new(),
    }
}

/// A replica that already shares `base` with the writers.
fn replica_with(
    codec: Codec,
    doc: DocumentId,
    peer: u64,
    base: &[Vec<u8>],
) -> Box<dyn CollabEngine> {
    let mut eng = make_engine(codec, doc, PeerId(peer), 1);
    for raw in base {
        eng.import(raw).unwrap();
    }
    eng
}

fn effects_for(applied: &Applied, id: EntityId) -> Vec<(EffectKind, bool, Option<String>)> {
    let mut out: Vec<_> = applied
        .effects
        .effects
        .iter()
        .filter(|e| e.entity == id)
        .map(|e| (e.kind, e.shadowed, e.field.clone()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Shadow detection compares each imported write with the live document, not with what the
/// importing replica wrote itself:
/// 1. a concurrent attribute write that loses to one the observer already holds is reported
///    shadowed with its field;
/// 2. a create under a parent the observer already saw deleted is a shadowed `NodeCreate`,
///    never a `NodeMove`;
/// 3. an attribute write on a node that is already hidden is shadowed and has no visible effect.
#[test]
fn round9_shadowed_writes_are_judged_against_live_state_on_both_codecs() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(90);
        let a = actor_id(9);
        let n = entity(901);
        let p = entity(902);
        let c = entity(903);
        let q = entity(904);
        let qc = entity(905);

        let mut author = make_engine(codec, doc, PeerId(72), 1);
        let mut base = Vec::new();
        for (g, intent) in [
            paragraph(n, None, 0),
            set_attr(n, "color", "red"),
            paragraph(p, None, 1),
            paragraph(q, None, 2),
            paragraph(qc, Some(q), 0),
        ]
        .into_iter()
        .enumerate()
        {
            base.push(
                author
                    .transact(origin(doc, a, PeerId(72), g as u128 + 1), intent)
                    .unwrap()
                    .raw,
            );
        }

        // 1. Concurrent `color` writes from writers 71 and 70; 71 wins on both codecs.
        let mut w71 = replica_with(codec, doc, 71, &base);
        let mut w70 = replica_with(codec, doc, 70, &base);
        let b71 = w71
            .transact(origin(doc, a, PeerId(71), 10), set_attr(n, "color", "blue"))
            .unwrap();
        let b70 = w70
            .transact(
                origin(doc, a, PeerId(70), 10),
                set_attr(n, "color", "green"),
            )
            .unwrap();
        let mut obs = replica_with(codec, doc, 73, &base);
        obs.import(&b71.raw).unwrap();
        let lost = obs.import(&b70.raw).unwrap();
        assert_eq!(
            obs.project().unwrap().nodes[&n]
                .attrs
                .get("color")
                .map(String::as_str),
            Some("blue"),
            "{codec:?}: writer 71 wins"
        );
        assert_eq!(
            effects_for(&lost, n),
            vec![(EffectKind::AttrWrite, true, Some(String::from("color")))],
            "{codec:?}: the losing write is shadowed with its field"
        );

        // 2. Create under a parent the observer already saw deleted.
        let mut w81 = replica_with(codec, doc, 81, &base);
        let mut w82 = replica_with(codec, doc, 82, &base);
        let del_p = w81
            .transact(origin(doc, a, PeerId(81), 11), Intent::DeleteNode { id: p })
            .unwrap();
        let make_c = w82
            .transact(origin(doc, a, PeerId(82), 11), paragraph(c, Some(p), 0))
            .unwrap();
        let mut obs = replica_with(codec, doc, 83, &base);
        obs.import(&del_p.raw).unwrap();
        let hidden_create = obs.import(&make_c.raw).unwrap();
        assert!(!obs.project().unwrap().nodes.contains_key(&c));
        assert_eq!(
            effects_for(&hidden_create, c),
            vec![(EffectKind::NodeCreate, true, None)],
            "{codec:?}: create under a deleted parent is a shadowed NodeCreate"
        );

        // 3. Attribute write on a node whose parent the observer already saw deleted.
        let mut w91 = replica_with(codec, doc, 91, &base);
        let mut w92 = replica_with(codec, doc, 92, &base);
        let del_q = w91
            .transact(origin(doc, a, PeerId(91), 12), Intent::DeleteNode { id: q })
            .unwrap();
        let attr_qc = w92
            .transact(
                origin(doc, a, PeerId(92), 12),
                set_attr(qc, "align", "start"),
            )
            .unwrap();
        let mut obs = replica_with(codec, doc, 93, &base);
        obs.import(&del_q.raw).unwrap();
        let hidden_attr = obs.import(&attr_qc.raw).unwrap();
        assert!(
            hidden_attr.effects.effects.iter().all(|e| e.shadowed),
            "{codec:?}: no visible effect for a write on a hidden node: {:?}",
            hidden_attr.effects.effects
        );
        assert_eq!(
            effects_for(&hidden_attr, qc),
            vec![(EffectKind::AttrWrite, true, Some(String::from("align")))],
            "{codec:?}: the hidden write is shadowed with its field"
        );
    }
}

/// One import that deletes an earlier sibling and then moves a later one under the same
/// parent: only the intended move and the delete are visible, matching the projection oracle.
#[test]
fn round9_delete_then_move_in_one_import_matches_oracle_on_both_codecs() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(91);
        let a = actor_id(9);
        let ids: Vec<EntityId> = (0..5).map(|i| entity(910 + i)).collect();
        let mut writer = make_engine(codec, doc, PeerId(74), 1);
        let mut base = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            base.push(
                writer
                    .transact(
                        origin(doc, a, PeerId(74), i as u128 + 1),
                        paragraph(*id, None, i as u32),
                    )
                    .unwrap()
                    .raw,
            );
        }
        let mut reader = replica_with(codec, doc, 75, &base);
        let since = writer.stamp();
        writer
            .transact(
                origin(doc, a, PeerId(74), 20),
                Intent::DeleteNode { id: ids[1] },
            )
            .unwrap();
        writer
            .transact(
                origin(doc, a, PeerId(74), 21),
                Intent::MoveNode {
                    id: ids[4],
                    new_parent: None,
                    index: Some(0),
                },
            )
            .unwrap();
        let raw = writer.delta(&since).unwrap();
        let effects =
            import_and_check_oracle("delete_then_move", codec, reader.as_mut(), &raw, &[ids[4]]);
        let visible: BTreeSet<(EntityId, EffectKind)> = effects
            .iter()
            .filter(|(_, _, shadowed)| !shadowed)
            .map(|(e, k, _)| (*e, *k))
            .collect();
        assert_eq!(
            visible,
            BTreeSet::from([
                (ids[1], EffectKind::NodeDelete),
                (ids[4], EffectKind::NodeMove)
            ]),
            "{codec:?}"
        );
        assert_eq!(reader.project().unwrap(), writer.project().unwrap());
    }
}

fn set_meta(key: &str, value: &str) -> Intent {
    Intent::SetMetadata {
        key: key.into(),
        value: Some(value.into()),
    }
}

/// A change that was waiting in a restored document becomes editable once its past arrives,
/// and the edits made in between can still be undone.
#[test]
fn round15_released_waiting_change_is_editable_and_keeps_undo_history() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(1501);
        let (alice, bob) = (PeerId(21), PeerId(22));
        let node = entity(1);
        let mut b = make_engine(codec, doc, bob, 1);
        let mut bob_edits = |group, intent| {
            b.transact(origin(doc, actor_id(2), bob, group), intent)
                .expect("bob edits")
                .raw
        };
        let insert = |pos, text: &str| Intent::TextInsert {
            target: node,
            pos,
            text: text.into(),
        };
        let first = bob_edits(1, paragraph(node, None, 0));
        let second = bob_edits(2, insert(0, "hello"));
        let third = bob_edits(3, insert(5, " world"));

        let mut a = make_engine(codec, doc, alice, 1);
        assert!(a.import(&second).expect("early change").pending);
        assert!(a.import(&third).expect("early change").pending);
        let saved = a.checkpoint(Cut::Full).expect("checkpoint");
        let mut a = make_engine(codec, doc, alice, 1);
        a.restore(&saved).expect("restore");
        let meanwhile = a
            .transact(origin(doc, actor_id(1), alice, 1), set_meta("k", "v"))
            .expect("edit while a change waits");
        b.import(&meanwhile.raw).expect("bob gets the edit");
        assert!(!a.import(&first).expect("missing past").pending);

        let batch = a
            .transact(origin(doc, actor_id(1), alice, 2), insert(11, "!"))
            .unwrap_or_else(|err| panic!("{codec:?}: edit of released text: {err:?}"));
        let text = |e: &dyn CollabEngine| e.project().expect("project").plain_text(node);
        assert_eq!(
            text(a.as_ref()).as_deref(),
            Some("hello world!"),
            "{codec:?}"
        );
        b.import(&batch.raw).expect("bob gets the edit");
        assert_eq!(
            text(b.as_ref()).as_deref(),
            Some("hello world!"),
            "{codec:?}"
        );

        for group in [3, 4] {
            let mut undo = origin(doc, actor_id(1), alice, group);
            undo.source = ActionSource::Undo;
            a.undo(undo)
                .unwrap_or_else(|err| panic!("{codec:?}: undo {group}: {err:?}"));
        }
        let after = a.project().expect("project");
        assert_eq!(after.plain_text(node).as_deref(), Some("hello world"));
        assert!(!after.metadata.contains_key("k"), "{codec:?}");
    }
}

/// A hostile change that claims to build on edits its victim has not made must not stop the
/// victim from typing, undoing, saving or reopening, whether the victim ever gets that far
/// (20 edits ahead) or its next edit releases the change (1 ahead).
#[test]
fn round15_change_built_on_unmade_edits_does_not_block_its_victim() {
    for (codec, ahead_by) in [
        (Codec::LoroV1, 1),
        (Codec::LoroV1, 20),
        (Codec::YrsV1, 1),
        (Codec::YrsV1, 20),
    ] {
        let doc = doc_id(1502);
        let (victim, mallory) = (PeerId(31), PeerId(32));
        let mut ahead = make_engine(codec, doc, victim, 1);
        let mut m = make_engine(codec, doc, mallory, 1);
        for n in 0..ahead_by {
            let batch = ahead
                .transact(
                    origin(doc, actor_id(1), victim, n),
                    set_meta("n", &n.to_string()),
                )
                .expect("invented edit");
            m.import(&batch.raw).expect("mallory");
        }
        let hostile = m
            .transact(origin(doc, actor_id(2), mallory, 1), set_meta("n", "bad"))
            .expect("hostile edit")
            .raw;

        let mut v = make_engine(codec, doc, victim, 1);
        // Yrs refuses a change naming the local writer's future clocks; Loro keeps it waiting.
        match v.import(&hostile) {
            Ok(applied) => assert!(applied.pending, "{codec:?}"),
            Err(err) => assert_eq!(codec, Codec::YrsV1, "{err:?}"),
        }
        v.transact(origin(doc, actor_id(1), victim, 1), set_meta("mine", "1"))
            .unwrap_or_else(|err| panic!("{codec:?}: blocked by a hostile change: {err:?}"));
        let mut undo = origin(doc, actor_id(1), victim, 2);
        undo.source = ActionSource::Undo;
        v.undo(undo)
            .unwrap_or_else(|err| panic!("{codec:?}: undo: {err:?}"));
        v.transact(origin(doc, actor_id(1), victim, 3), set_meta("mine", "2"))
            .expect("edit after undo");
        let saved = v.checkpoint(Cut::Full).expect("checkpoint");
        let mut again = make_engine(codec, doc, victim, 1);
        again.restore(&saved).expect("reopens");
        again
            .transact(origin(doc, actor_id(1), victim, 4), set_meta("more", "3"))
            .unwrap_or_else(|err| panic!("{codec:?}: blocked after reopening: {err:?}"));
        let meta = again.project().expect("project").metadata;
        assert_eq!(meta.get("mine").map(String::as_str), Some("2"), "{codec:?}");
    }
}

/// A change that waits too long on Loro asks the host to fetch what is missing, once, and
/// keeps waiting: it still lands when its past arrives.
#[test]
fn round15_loro_change_waiting_too_long_asks_for_a_resync() {
    let doc = doc_id(1504);
    let (alice, bob) = (PeerId(41), PeerId(42));
    let mut b = make_engine(Codec::LoroV1, doc, bob, 1);
    let first = b
        .transact(origin(doc, actor_id(2), bob, 1), set_meta("a", "1"))
        .expect("first")
        .raw;
    let second = b
        .transact(origin(doc, actor_id(2), bob, 2), set_meta("b", "2"))
        .expect("second")
        .raw;
    let mut a = make_engine(Codec::LoroV1, doc, alice, 1);
    assert!(a.import(&second).expect("waits").pending);
    for n in 0..MAX_LORO_PENDING_AGE_IMPORTS {
        assert!(!a.take_resync_request(), "asked after {n} imports");
        // Imports of nothing new still count.
        a.import(&second).expect("again");
    }
    assert!(a.take_resync_request());
    a.import(&second).expect("again");
    assert!(!a.take_resync_request(), "asked once");
    assert_eq!(a.dropped_waiting_changes(), 0);
    assert!(!a.import(&first).expect("past").pending);
    assert_eq!(a.project().expect("project").metadata.len(), 2);
}
