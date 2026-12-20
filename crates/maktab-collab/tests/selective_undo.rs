//! S05-01 TDD tests for peer-scoped selective undo/redo, Arabic harakat/bidi preservation,
//! concurrent descendant safety, and permission enforcement.

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_protocol::collab::{
    ActionSource, Codec, CollabError, Digest, EntityId, Intent, LocalOrigin, PeerId,
    UndoBlockReason, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use std::collections::BTreeMap;
use uuid::Uuid;

fn doc_id(n: u128) -> DocumentId {
    DocumentId(Uuid::from_u128(0x5900_0000 + n))
}

fn actor_id(n: u128) -> ActorId {
    ActorId(Uuid::from_u128(0xA900_0000 + n))
}

fn entity(n: u128) -> EntityId {
    EntityId(Uuid::from_u128(0xE900_0000 + n))
}

fn caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    }
}

fn make_engine(codec: Codec, doc: DocumentId, peer: PeerId, epoch: u32) -> Box<dyn CollabEngine> {
    open_engine(
        EngineConfig {
            doc_id: doc,
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch,
            peer,
            manifest: Digest([0x11; 32]),
        },
        caps(),
    )
    .expect("open engine")
}

fn mk_origin(
    doc: DocumentId,
    actor: ActorId,
    peer: PeerId,
    group: u128,
    source: ActionSource,
    role: DocumentRole,
) -> LocalOrigin {
    LocalOrigin {
        doc_id: doc,
        account_id: actor,
        peer,
        action_group: Uuid::from_u128(0x8000 + group),
        source,
        role,
    }
}

#[test]
fn undo_local_insertion_around_remote_arabic_preserves_harakat_and_bidi() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(1);
        let alice = actor_id(1);
        let bob = actor_id(2);
        let p_node = entity(1);

        let mut eng_a = make_engine(codec, doc, PeerId(10), 1);
        let mut eng_b = make_engine(codec, doc, PeerId(20), 1);

        // Genesis paragraph imported by both (excluded from undo).
        let gen = eng_a
            .transact(
                mk_origin(
                    doc,
                    alice,
                    PeerId(10),
                    1,
                    ActionSource::Import,
                    DocumentRole::Owner,
                ),
                Intent::CreateNode {
                    id: p_node,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        eng_b.import(&gen.raw).unwrap();

        // Bob inserts Arabic text with harakat (fatha + sukun), Arabic-Indic digits, and Latin ref.
        let arabic = "عَقْد ١٢ A3";
        let bob_edit = eng_b
            .transact(
                mk_origin(
                    doc,
                    bob,
                    PeerId(20),
                    2,
                    ActionSource::UserEdit,
                    DocumentRole::Editor,
                ),
                Intent::TextInsert {
                    target: p_node,
                    pos: 0,
                    text: String::from(arabic),
                },
            )
            .unwrap();
        eng_a.import(&bob_edit.raw).unwrap();
        assert_eq!(
            eng_a.project().unwrap().plain_text(p_node).as_deref(),
            Some(arabic)
        );

        // Alice inserts local prefix and suffix around Bob's Arabic text.
        let prefix = "Draft: ";
        let a_prefix = eng_a
            .transact(
                mk_origin(
                    doc,
                    alice,
                    PeerId(10),
                    10,
                    ActionSource::UserEdit,
                    DocumentRole::Editor,
                ),
                Intent::TextInsert {
                    target: p_node,
                    pos: 0,
                    text: String::from(prefix),
                },
            )
            .unwrap();
        eng_b.import(&a_prefix.raw).unwrap();

        let expected_with_prefix = format!("{prefix}{arabic}");
        assert_eq!(
            eng_a.project().unwrap().plain_text(p_node).as_deref(),
            Some(expected_with_prefix.as_str())
        );

        // Alice undoes her local insertion: Bob's Arabic text with exact harakat & bidi MUST survive!
        let undo_batch = eng_a
            .undo(mk_origin(
                doc,
                alice,
                PeerId(10),
                11,
                ActionSource::Undo,
                DocumentRole::Editor,
            ))
            .expect("alice local undo");
        eng_b.import(&undo_batch.raw).unwrap();

        let text_a = eng_a.project().unwrap().plain_text(p_node).unwrap();
        let text_b = eng_b.project().unwrap().plain_text(p_node).unwrap();
        assert_eq!(
            text_a, arabic,
            "harakat/bidi must survive undo on {codec:?}"
        );
        assert_eq!(
            text_a.as_bytes(),
            arabic.as_bytes(),
            "exact UTF-8 bytes without normalization"
        );
        assert_eq!(
            text_b, arabic,
            "peer B must converge to exact Arabic text after undo"
        );
    }
}

#[test]
fn non_undoable_origins_excluded_and_redo_after_permission_loss_fails() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(2);
        let alice = actor_id(1);
        let p_node = entity(2);

        let mut eng = make_engine(codec, doc, PeerId(10), 1);

        // Import and Policy origins must NEVER enter the undo stack.
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                1,
                ActionSource::Import,
                DocumentRole::Owner,
            ),
            Intent::CreateNode {
                id: p_node,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                2,
                ActionSource::Policy,
                DocumentRole::Owner,
            ),
            Intent::SetMetadata {
                key: String::from("policy"),
                value: Some(String::from("locked")),
            },
        )
        .unwrap();

        // Undo stack is empty because only Import and Policy ran.
        assert_eq!(
            eng.undo(mk_origin(
                doc,
                alice,
                PeerId(10),
                3,
                ActionSource::Undo,
                DocumentRole::Owner
            )),
            Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::EmptyStack
            })
        );

        // User edit enters undo stack.
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                4,
                ActionSource::ImeComposition,
                DocumentRole::Editor,
            ),
            Intent::TextInsert {
                target: p_node,
                pos: 0,
                text: String::from("مرحبا"),
            },
        )
        .unwrap();

        // Undo succeeds as Editor.
        eng.undo(mk_origin(
            doc,
            alice,
            PeerId(10),
            5,
            ActionSource::Undo,
            DocumentRole::Editor,
        ))
        .expect("undo while editor");
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some("")
        );

        // Role downgraded to Viewer -> redo MUST fail with PermissionDenied!
        let before = eng.project().unwrap().canonical_digest();
        assert_eq!(
            eng.redo(mk_origin(
                doc,
                alice,
                PeerId(10),
                6,
                ActionSource::Redo,
                DocumentRole::Viewer
            )),
            Err(CollabError::PermissionDenied)
        );
        assert_eq!(eng.project().unwrap().canonical_digest(), before);

        // Restored to Editor -> redo succeeds.
        eng.redo(mk_origin(
            doc,
            alice,
            PeerId(10),
            7,
            ActionSource::Redo,
            DocumentRole::Editor,
        ))
        .expect("redo once editor again");
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some("مرحبا")
        );
    }
}

#[test]
fn undo_refuses_to_destroy_teammate_descendant_inserted_under_local_parent() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(3);
        let alice = actor_id(1);
        let bob = actor_id(2);
        let section = entity(30);
        let bob_child = entity(31);

        let mut eng_a = make_engine(codec, doc, PeerId(10), 1);
        let mut eng_b = make_engine(codec, doc, PeerId(20), 1);

        // Alice creates a parent section locally.
        let b_create = eng_a
            .transact(
                mk_origin(
                    doc,
                    alice,
                    PeerId(10),
                    1,
                    ActionSource::UserEdit,
                    DocumentRole::Editor,
                ),
                Intent::CreateNode {
                    id: section,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("section"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        eng_b.import(&b_create.raw).unwrap();

        // Bob inserts a child paragraph inside Alice's section.
        let b_child = eng_b
            .transact(
                mk_origin(
                    doc,
                    bob,
                    PeerId(20),
                    2,
                    ActionSource::UserEdit,
                    DocumentRole::Editor,
                ),
                Intent::CreateNode {
                    id: bob_child,
                    parent: Some(section),
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        eng_a.import(&b_child.raw).unwrap();

        // Alice tries to undo creating `section`: MUST be blocked so Bob's child is not lost!
        let before = eng_a.project().unwrap().canonical_digest();
        assert_eq!(
            eng_a.undo(mk_origin(
                doc,
                alice,
                PeerId(10),
                3,
                ActionSource::Undo,
                DocumentRole::Editor
            )),
            Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::ConcurrentDescendant
            })
        );
        assert_eq!(eng_a.project().unwrap().canonical_digest(), before);
        assert!(eng_a.project().unwrap().nodes.contains_key(&bob_child));
    }
}

#[test]
fn account_change_resets_incompatible_undo_history() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(4);
        let alice = actor_id(1);
        let carol = actor_id(3);
        let n1 = entity(40);

        let mut eng = make_engine(codec, doc, PeerId(10), 1);
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                1,
                ActionSource::UserEdit,
                DocumentRole::Editor,
            ),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();

        // Different account cannot undo Alice's history.
        assert_eq!(
            eng.undo(mk_origin(
                doc,
                carol,
                PeerId(10),
                2,
                ActionSource::Undo,
                DocumentRole::Editor
            )),
            Err(CollabError::BlockedUndo {
                reason: UndoBlockReason::AccountMismatch
            })
        );
    }
}

#[test]
fn two_transactions_in_one_action_group_and_compound_revert_in_one_undo() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc = doc_id(5);
        let alice = actor_id(1);
        let p_node = entity(50);

        let mut eng = make_engine(codec, doc, PeerId(10), 1);
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                1,
                ActionSource::Import,
                DocumentRole::Owner,
            ),
            Intent::CreateNode {
                id: p_node,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();

        // Two separate transact calls sharing action_group = 100 must merge into ONE undo step.
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                100,
                ActionSource::ImeComposition,
                DocumentRole::Editor,
            ),
            Intent::TextInsert {
                target: p_node,
                pos: 0,
                text: String::from("Hello "),
            },
        )
        .unwrap();
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                100,
                ActionSource::ImeComposition,
                DocumentRole::Editor,
            ),
            Intent::TextInsert {
                target: p_node,
                pos: 6,
                text: String::from("World"),
            },
        )
        .unwrap();
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some("Hello World")
        );

        // One Compound in a new action_group = 200 forms a second independent undo step.
        eng.transact(
            mk_origin(
                doc,
                alice,
                PeerId(10),
                200,
                ActionSource::UserEdit,
                DocumentRole::Editor,
            ),
            Intent::Compound(vec![
                Intent::TextInsert {
                    target: p_node,
                    pos: 11,
                    text: String::from("!"),
                },
                Intent::SetAttr {
                    id: p_node,
                    key: String::from("tone"),
                    value: Some(String::from("excited")),
                },
            ]),
        )
        .unwrap();
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some("Hello World!")
        );

        // First undo reverts ONLY the Compound group (200).
        eng.undo(mk_origin(
            doc,
            alice,
            PeerId(10),
            300,
            ActionSource::Undo,
            DocumentRole::Editor,
        ))
        .expect("undo compound group");
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some("Hello World"),
            "first undo must revert only group 200 on {codec:?}"
        );
        assert!(!eng.project().unwrap().nodes[&p_node]
            .attrs
            .contains_key("tone"));

        // Second undo reverts BOTH transactions in group 100 together!
        eng.undo(mk_origin(
            doc,
            alice,
            PeerId(10),
            301,
            ActionSource::Undo,
            DocumentRole::Editor,
        ))
        .expect("undo grouped transactions");
        assert_eq!(
            eng.project().unwrap().plain_text(p_node).as_deref(),
            Some(""),
            "one undo must revert both grouped transactions on {codec:?}"
        );
    }
}
