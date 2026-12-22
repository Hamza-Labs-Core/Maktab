//! S05-01 SDK `DocumentActor` ownership, prepare/commit journaling, reopen op_id uniqueness,
//! stale-checkpoint fresh-peer allocation, and OFFER+UPDATE wire tests.

use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig, PreparedTransaction};
use maktab_collab::identity::PeerRegistry;
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_protocol::collab::{
    decode_frame_header, decode_offer_cbor, ActionSource, Applied, Batch, Checkpoint, Codec,
    CollabError, Cut, Digest, EntityId, FrameKind, Intent, LocalOrigin, PeerId, Stamp,
    COLLAB_FRAME_HEADER_LEN, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{ActorId, DocumentId, DocumentRole};
use maktab_sdk::collab::{
    DocumentActor, InMemoryJournalStore, JournalStore, PersistedPeer, RemoteChange,
};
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

#[test]
fn open_replays_checkpoint_and_journal_so_transact_before_restore_never_reuses_clocks() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc_id = DocumentId(Uuid::from_u128(0x5D00_0003 + u128::from(codec.wire_id())));
        let actor_id = ActorId(Uuid::from_u128(0xAD00_0003));
        let n1 = EntityId(Uuid::from_u128(0xED00_0003));
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };

        let mut reg = PeerRegistry::new();
        let lease1 = reg.allocate_exclusive(doc_id, "desktop-reopen").unwrap();
        let peer1 = lease1.peer();
        let cfg = EngineConfig {
            doc_id,
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: peer1,
            manifest: Digest([0x44; 32]),
        };

        let mut actor =
            DocumentActor::open(cfg, caps, lease1, InMemoryJournalStore::new()).unwrap();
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
        // Checkpoint after b1, then write b2 WITHOUT taking a newer checkpoint.
        let _cp1 = actor.checkpoint(Cut::Full).unwrap();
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
                    text: String::from("hello"),
                },
            )
            .unwrap();

        let store = actor.close(&mut reg);
        let persisted = store.load_peer_state(doc_id).unwrap();
        let lease2 = reg
            .claim_existing(doc_id, persisted.peer, persisted.counter, "desktop-reopen")
            .unwrap();

        // Reopen and IMMEDIATELY transact BEFORE any explicit `restore()` call.
        let mut reopened = DocumentActor::open(cfg, caps, lease2, store).unwrap();
        assert_eq!(
            reopened.project().unwrap().plain_text(n1).as_deref(),
            Some("hello")
        );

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
                    text: String::from(" world"),
                },
            )
            .unwrap();
        assert_ne!(b3.op_id, b1.op_id);
        assert_ne!(b3.op_id, b2.op_id);
        assert_eq!(
            reopened.project().unwrap().plain_text(n1).as_deref(),
            Some("hello world")
        );

        // A second replica importing b1, b2, b3 must converge identically (no clock collision).
        let mut replica = open_engine(
            EngineConfig {
                peer: PeerId(99),
                ..cfg
            },
            caps,
        )
        .unwrap();
        replica.import(&b1.raw).unwrap();
        replica.import(&b2.raw).unwrap();
        replica.import(&b3.raw).unwrap();
        assert_eq!(
            replica.project().unwrap().canonical_digest(),
            reopened.project().unwrap().canonical_digest()
        );

        let _ = reopened.close(&mut reg);

        // Negative test: a store reporting journaled clocks without any backing checkpoint/entries
        // MUST fail closed on open with ReusedPeer instead of resetting to clock 0.
        let mut truncated_store = InMemoryJournalStore::new();
        let orphan_lease = reg.allocate_exclusive(doc_id, "orphan").unwrap();
        let orphan_peer = orphan_lease.peer();
        truncated_store
            .save_peer_state(
                doc_id,
                PersistedPeer {
                    peer: orphan_peer,
                    counter: 5,
                    max_engine_clock: 12,
                },
            )
            .unwrap();
        let err = DocumentActor::open(
            EngineConfig {
                peer: orphan_peer,
                ..cfg
            },
            caps,
            orphan_lease,
            truncated_store,
        )
        .err();
        assert_eq!(err, Some(CollabError::ReusedPeer { peer: orphan_peer }));
    }
}

#[test]
fn sdk_undo_and_redo_preserve_stacks_and_original_error_on_failed_journal_append() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc_id = DocumentId(Uuid::from_u128(0x5D00_0010 + u128::from(codec.wire_id())));
        let actor_id = ActorId(Uuid::from_u128(0xAD00_0010));
        let n1 = EntityId(Uuid::from_u128(0xED00_0010));
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let mut reg = PeerRegistry::new();
        let lease = reg.allocate_exclusive(doc_id, "undo-writer").unwrap();
        let peer = lease.peer();
        let mut actor = DocumentActor::open(
            EngineConfig {
                doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer,
                manifest: Digest([0x55; 32]),
            },
            caps,
            lease,
            InMemoryJournalStore::new(),
        )
        .unwrap();

        let base_origin = LocalOrigin {
            doc_id,
            account_id: actor_id,
            peer,
            action_group: Uuid::from_u128(1),
            source: ActionSource::Import,
            role: DocumentRole::Owner,
        };
        actor
            .transact(
                base_origin,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        actor
            .transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(10),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("alpha"),
                },
            )
            .unwrap();
        actor
            .transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(11),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 5,
                    text: String::from(" beta"),
                },
            )
            .unwrap();
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("alpha beta")
        );

        // Fail journal append during undo: original error preserved, live doc untouched,
        // AND undo stack remains intact so retrying undo succeeds cleanly.
        actor.store_mut().fail_next_append = true;
        let undo_origin = LocalOrigin {
            source: ActionSource::Undo,
            action_group: Uuid::from_u128(12),
            ..base_origin
        };
        assert_eq!(actor.undo(undo_origin), Err(CollabError::StorageFailed));
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("alpha beta")
        );
        assert!(!actor.is_poisoned());

        actor
            .undo(undo_origin)
            .expect("retry undo after append failure");
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("alpha")
        );

        // Fail journal append during redo: original error preserved, redo stack intact,
        // and retrying redo restores "alpha beta".
        actor.store_mut().fail_next_append = true;
        let redo_origin = LocalOrigin {
            source: ActionSource::Redo,
            action_group: Uuid::from_u128(13),
            ..base_origin
        };
        assert_eq!(actor.redo(redo_origin), Err(CollabError::StorageFailed));
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("alpha")
        );
        assert!(!actor.is_poisoned());

        actor
            .redo(redo_origin)
            .expect("retry redo after append failure");
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("alpha beta")
        );
    }
}

#[test]
fn failed_transact_write_preserves_undo_history_for_previous_edit() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let doc_id = DocumentId(Uuid::from_u128(0x5D00_0030 + u128::from(codec.wire_id())));
        let actor_id = ActorId(Uuid::from_u128(0xAD00_0030));
        let n1 = EntityId(Uuid::from_u128(0xED00_0030));
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let mut reg = PeerRegistry::new();
        let lease = reg.allocate_exclusive(doc_id, "abort-undo-writer").unwrap();
        let peer = lease.peer();
        let mut actor = DocumentActor::open(
            EngineConfig {
                doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer,
                manifest: Digest([0x77; 32]),
            },
            caps,
            lease,
            InMemoryJournalStore::new(),
        )
        .unwrap();

        let base_origin = LocalOrigin {
            doc_id,
            account_id: actor_id,
            peer,
            action_group: Uuid::from_u128(1),
            source: ActionSource::Import,
            role: DocumentRole::Owner,
        };
        actor
            .transact(
                base_origin,
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        actor
            .transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(10),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("hello"),
                },
            )
            .unwrap();
        actor
            .transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(11),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 5,
                    text: String::from(" world"),
                },
            )
            .unwrap();

        // Fail journal append on the next transact write -> live doc and committed undo history
        // MUST remain intact so undoing the previous edit succeeds immediately!
        actor.store_mut().fail_next_append = true;
        assert_eq!(
            actor.transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(12),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 11,
                    text: String::from(" aborted"),
                },
            ),
            Err(CollabError::StorageFailed)
        );
        assert!(!actor.is_poisoned());
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("hello world")
        );

        let undo_origin = LocalOrigin {
            source: ActionSource::Undo,
            action_group: Uuid::from_u128(20),
            ..base_origin
        };
        actor.undo(undo_origin).unwrap_or_else(|e| {
            panic!("undo previous edit after failed transact on {codec:?}: {e:?}")
        });
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("hello")
        );

        actor
            .undo(LocalOrigin {
                action_group: Uuid::from_u128(21),
                ..undo_origin
            })
            .unwrap_or_else(|e| panic!("second undo after failed transact on {codec:?}: {e:?}"));
        assert_eq!(actor.project().unwrap().plain_text(n1).as_deref(), Some(""));

        // Redo also remains consistent across both engines.
        actor
            .redo(LocalOrigin {
                source: ActionSource::Redo,
                action_group: Uuid::from_u128(22),
                ..base_origin
            })
            .expect("redo after undo");
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("hello")
        );

        // If an undo append fails and is abandoned for a new transact, live undo_mgr, shadow,
        // and tracker reset together cleanly so the new edit can still be undone.
        actor.store_mut().fail_next_append = true;
        assert_eq!(actor.undo(undo_origin), Err(CollabError::StorageFailed));
        actor
            .transact(
                LocalOrigin {
                    source: ActionSource::UserEdit,
                    action_group: Uuid::from_u128(30),
                    ..base_origin
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 5,
                    text: String::from("!"),
                },
            )
            .expect("new transact after abandoned undo");
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("hello!")
        );
        actor
            .undo(LocalOrigin {
                action_group: Uuid::from_u128(31),
                ..undo_origin
            })
            .expect("undo newly committed edit after resync");
        assert_eq!(
            actor.project().unwrap().plain_text(n1).as_deref(),
            Some("hello")
        );
    }
}

struct FailCommitEngine {
    inner: Box<dyn CollabEngine>,
    fail_next_commit: bool,
    /// The next import succeeds but leaves the engine poisoned, as a diverged integration of a
    /// buffered frame does.
    poison_on_import: bool,
    poisoned: bool,
}

impl CollabEngine for FailCommitEngine {
    fn is_poisoned(&self) -> bool {
        self.poisoned || self.inner.is_poisoned()
    }
    fn stamp(&self) -> Stamp {
        self.inner.stamp()
    }
    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch, CollabError> {
        self.inner.transact(origin, intent)
    }
    fn import(&mut self, raw: &[u8]) -> Result<Applied, CollabError> {
        let applied = self.inner.import(raw)?;
        self.poisoned |= self.poison_on_import;
        Ok(applied)
    }
    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>, CollabError> {
        self.inner.delta(since)
    }
    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint, CollabError> {
        self.inner.checkpoint(cut)
    }
    fn restore(&mut self, cp: &Checkpoint) -> Result<(), CollabError> {
        self.inner.restore(cp)
    }
    fn project(&self) -> Result<SemanticDoc, CollabError> {
        self.inner.project()
    }
    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.inner.undo(origin)
    }
    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.inner.redo(origin)
    }
    fn inspect_text_identities(
        &self,
        target: EntityId,
    ) -> Result<Vec<maktab_collab::engine::TextCharIdentity>, CollabError> {
        self.inner.inspect_text_identities(target)
    }
    fn import_snapshot_preserving_history(
        &mut self,
        cp: &Checkpoint,
    ) -> Result<Applied, CollabError> {
        self.inner.import_snapshot_preserving_history(cp)
    }
    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_transact(origin, intent)
    }
    fn prepare_undo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_undo(origin)
    }
    fn prepare_redo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_redo(origin)
    }
    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch, CollabError> {
        if self.fail_next_commit {
            self.fail_next_commit = false;
            return Err(CollabError::MissingBase);
        }
        self.inner.commit_prepared(prepared)
    }
    fn abort_prepared(&mut self) {
        self.inner.abort_prepared();
    }
    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64, CollabError> {
        self.inner.peer_clock_in_stamp(stamp, peer)
    }
}

#[test]
fn commit_error_after_journal_append_poisons_actor_and_reopen_recovers_from_journal() {
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0020));
    let actor_id = ActorId(Uuid::from_u128(0xAD00_0020));
    let n1 = EntityId(Uuid::from_u128(0xED00_0020));
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(doc_id, "poison-test").unwrap();
    let peer = lease.peer();
    let cfg = EngineConfig {
        doc_id,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer,
        manifest: Digest([0x66; 32]),
    };

    let inner = open_engine(cfg, caps).unwrap();
    let fault_engine = Box::new(FailCommitEngine {
        inner,
        fail_next_commit: true,
        poison_on_import: false,
        poisoned: false,
    });
    let mut actor = DocumentActor::open_with_engine(
        cfg,
        caps,
        lease,
        InMemoryJournalStore::new(),
        fault_engine,
    )
    .unwrap();

    let origin = LocalOrigin {
        doc_id,
        account_id: actor_id,
        peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Owner,
    };

    // Journal append succeeds, then engine commit fails -> actor MUST become poisoned.
    assert_eq!(
        actor.transact(
            origin,
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        ),
        Err(CollabError::MissingBase)
    );
    assert!(actor.is_poisoned());
    assert_eq!(actor.project().err(), Some(CollabError::MissingBase));
    assert_eq!(
        actor.checkpoint(Cut::Full).err(),
        Some(CollabError::MissingBase)
    );
    assert_eq!(
        actor
            .transact(
                LocalOrigin {
                    action_group: Uuid::from_u128(2),
                    ..origin
                },
                Intent::SetMetadata {
                    key: String::from("k"),
                    value: Some(String::from("v")),
                },
            )
            .err(),
        Some(CollabError::MissingBase)
    );

    // Close the poisoned actor and reopen from the durable store -> recovers the journaled op!
    let store = actor.close(&mut reg);
    let persisted = store.load_peer_state(doc_id).unwrap();
    let lease2 = reg
        .claim_existing(doc_id, persisted.peer, persisted.counter, "poison-test")
        .unwrap();
    let recovered = DocumentActor::open(cfg, caps, lease2, store).unwrap();
    assert!(!recovered.is_poisoned());
    assert!(recovered.project().unwrap().nodes.contains_key(&n1));
}

fn yrs_fixture(doc_seed: u128, peer: PeerId) -> (EngineConfig, EngineCapabilities, LocalOrigin) {
    let doc_id = DocumentId(Uuid::from_u128(doc_seed));
    let cfg = EngineConfig {
        doc_id,
        codec: Codec::YrsV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer,
        manifest: Digest([0x67; 32]),
    };
    let caps = EngineCapabilities {
        loro_enabled: false,
        yrs_enabled: true,
    };
    let origin = LocalOrigin {
        doc_id,
        account_id: ActorId(Uuid::from_u128(0xAD00_0021)),
        peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Owner,
    };
    (cfg, caps, origin)
}

fn set_meta(key: &str) -> Intent {
    Intent::SetMetadata {
        key: String::from(key),
        value: Some(String::from("v")),
    }
}

/// A poisoned engine poisons its actor, even when the import that broke it returned `Ok`, and
/// reopening recovers the journaled edits.
#[test]
fn engine_poisoned_by_an_import_poisons_the_actor_until_reopen() {
    let mut reg = PeerRegistry::new();
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0021));
    let lease = reg.allocate_exclusive(doc_id, "poison-import").unwrap();
    let (cfg, caps, origin) = yrs_fixture(0x5D00_0021, lease.peer());
    let engine = Box::new(FailCommitEngine {
        inner: open_engine(cfg, caps).unwrap(),
        fail_next_commit: false,
        poison_on_import: true,
        poisoned: false,
    });
    let mut actor =
        DocumentActor::open_with_engine(cfg, caps, lease, InMemoryJournalStore::new(), engine)
            .unwrap();
    actor.transact(origin, set_meta("mine")).unwrap();
    assert!(!actor.is_poisoned());

    let (remote_cfg, _, remote_origin) = yrs_fixture(0x5D00_0021, PeerId(77));
    let mut remote = open_engine(remote_cfg, caps).unwrap();
    let frame = remote.transact(remote_origin, set_meta("theirs")).unwrap();
    actor.import(&frame.raw).expect("the import itself is fine");

    assert!(actor.is_poisoned());
    assert!(!actor.has_pending_replay());
    assert_eq!(actor.project().err(), Some(CollabError::MissingBase));
    assert_eq!(
        actor.import(&frame.raw).err(),
        Some(CollabError::MissingBase)
    );
    assert_eq!(
        actor.transact(origin, set_meta("lost")).err(),
        Some(CollabError::MissingBase)
    );

    let store = actor.close(&mut reg);
    let persisted = store.load_peer_state(doc_id).unwrap();
    let lease = reg
        .claim_existing(doc_id, persisted.peer, persisted.counter, "poison-import")
        .unwrap();
    let recovered = DocumentActor::open(cfg, caps, lease, store).unwrap();
    assert!(!recovered.is_poisoned());
    assert!(recovered.project().unwrap().metadata.contains_key("mine"));
}

/// Edits on top of a colleague's change reopen without a checkpoint, because the store keeps the
/// colleague's change too. If the store lost it, the edits cannot be replayed: open reports that
/// as `ReusedPeer`, never as a corrupt journal.
#[test]
fn reopen_without_the_remote_base_of_journaled_edits_reports_reused_peer() {
    let mut reg = PeerRegistry::new();
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0022));
    let lease = reg.allocate_exclusive(doc_id, "lost-base").unwrap();
    let peer = lease.peer();
    let (cfg, caps, origin) = yrs_fixture(0x5D00_0022, peer);
    let mut actor = DocumentActor::open(cfg, caps, lease, InMemoryJournalStore::new()).unwrap();

    let (remote_cfg, _, remote_origin) = yrs_fixture(0x5D00_0022, PeerId(77));
    let mut remote = open_engine(remote_cfg, caps).unwrap();
    let base = remote.transact(remote_origin, set_meta("k")).unwrap();
    actor.import(&base.raw).unwrap();
    // Both edits overwrite the remote value, so the second builds on the first.
    for _ in 0..2 {
        actor.transact(origin, set_meta("k")).unwrap();
    }

    let live = actor.project().unwrap();
    let store = actor.close(&mut reg);
    let mut lossy = InMemoryJournalStore::new();
    for entry in store.entries(doc_id) {
        lossy.append_atomic(entry).unwrap();
    }
    let persisted = store.load_peer_state(doc_id).unwrap();
    let lease = reg
        .claim_existing(doc_id, persisted.peer, persisted.counter, "lost-base")
        .unwrap();
    let reopened = DocumentActor::open(cfg, caps, lease, store).expect("nothing was lost");
    assert_eq!(reopened.project().unwrap(), live);
    let _ = reopened.close(&mut reg);

    let lease = reg
        .claim_existing(doc_id, persisted.peer, persisted.counter, "lost-base")
        .unwrap();
    assert_eq!(
        DocumentActor::open(cfg, caps, lease, lossy).err(),
        Some(CollabError::ReusedPeer { peer })
    );
}

/// Wraps a real engine and pretends each import leaves `steps_per_import` slices of replay
/// work queued, so the actor's pump can be observed without a large remote document.
struct SteppedReplayEngine {
    inner: Box<dyn CollabEngine>,
    steps_per_import: usize,
    remaining: usize,
    steps_run: std::rc::Rc<std::cell::Cell<usize>>,
}

impl CollabEngine for SteppedReplayEngine {
    fn stamp(&self) -> Stamp {
        self.inner.stamp()
    }
    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch, CollabError> {
        self.inner.transact(origin, intent)
    }
    fn import(&mut self, raw: &[u8]) -> Result<Applied, CollabError> {
        let mut applied = self.inner.import(raw)?;
        self.remaining = self.steps_per_import;
        applied.pending = applied.pending || self.remaining > 0;
        Ok(applied)
    }
    fn replay_step(&mut self) -> Result<Applied, CollabError> {
        assert!(self.remaining > 0, "replay_step called with no queued work");
        self.remaining -= 1;
        self.steps_run.set(self.steps_run.get() + 1);
        Ok(Applied {
            at: self.inner.stamp(),
            effects: Default::default(),
            pending: self.remaining > 0,
            changed: Vec::new(),
        })
    }
    fn has_pending_replay(&self) -> bool {
        self.remaining > 0
    }
    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>, CollabError> {
        self.inner.delta(since)
    }
    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint, CollabError> {
        self.inner.checkpoint(cut)
    }
    fn restore(&mut self, cp: &Checkpoint) -> Result<(), CollabError> {
        self.inner.restore(cp)
    }
    fn project(&self) -> Result<SemanticDoc, CollabError> {
        self.inner.project()
    }
    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.inner.undo(origin)
    }
    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch, CollabError> {
        self.inner.redo(origin)
    }
    fn inspect_text_identities(
        &self,
        target: EntityId,
    ) -> Result<Vec<maktab_collab::engine::TextCharIdentity>, CollabError> {
        self.inner.inspect_text_identities(target)
    }
    fn import_snapshot_preserving_history(
        &mut self,
        cp: &Checkpoint,
    ) -> Result<Applied, CollabError> {
        self.inner.import_snapshot_preserving_history(cp)
    }
    fn prepare_transact(
        &mut self,
        origin: LocalOrigin,
        intent: Intent,
    ) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_transact(origin, intent)
    }
    fn prepare_undo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_undo(origin)
    }
    fn prepare_redo(&mut self, origin: LocalOrigin) -> Result<PreparedTransaction, CollabError> {
        self.inner.prepare_redo(origin)
    }
    fn commit_prepared(&mut self, prepared: PreparedTransaction) -> Result<Batch, CollabError> {
        self.inner.commit_prepared(prepared)
    }
    fn abort_prepared(&mut self) {
        self.inner.abort_prepared();
    }
    fn peer_clock_in_stamp(&self, stamp: &Stamp, peer: PeerId) -> Result<u64, CollabError> {
        self.inner.peer_clock_in_stamp(stamp, peer)
    }
}

#[test]
fn actor_pumps_queued_replay_through_the_engine_trait_in_bounded_steps() {
    let doc_id = DocumentId(Uuid::from_u128(0x5D00_0030));
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let cfg_for = |peer: PeerId| EngineConfig {
        doc_id,
        codec: Codec::LoroV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer,
        manifest: Digest([0x67; 32]),
    };

    // A remote writer produces one update.
    let mut reg = PeerRegistry::new();
    let remote_lease = reg.allocate_exclusive(doc_id, "pump-remote").unwrap();
    let remote_peer = remote_lease.peer();
    let mut remote = open_engine(cfg_for(remote_peer), caps).unwrap();
    let base = remote.stamp();
    remote
        .transact(
            LocalOrigin {
                doc_id,
                account_id: ActorId(Uuid::from_u128(0xAD00_0031)),
                peer: remote_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Owner,
            },
            Intent::CreateNode {
                id: EntityId(Uuid::from_u128(0xED00_0030)),
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let raw = remote.delta(&base).unwrap();

    let lease = reg.allocate_exclusive(doc_id, "pump-local").unwrap();
    let peer = lease.peer();
    let steps_run = std::rc::Rc::new(std::cell::Cell::new(0));
    let engine = Box::new(SteppedReplayEngine {
        inner: open_engine(cfg_for(peer), caps).unwrap(),
        steps_per_import: 3,
        remaining: 0,
        steps_run: steps_run.clone(),
    });
    let mut actor = DocumentActor::open_with_engine(
        cfg_for(peer),
        caps,
        lease,
        InMemoryJournalStore::new(),
        engine,
    )
    .unwrap();
    assert!(!actor.has_pending_replay());
    assert!(actor.drain_replay(10).unwrap().is_empty());

    let applied = actor.import(&raw).unwrap();
    assert!(applied.pending, "queued replay is reported as pending");
    assert!(actor.has_pending_replay());

    // The host pumps in bounded slices; each call runs exactly one engine step.
    let first = actor.drain_replay(2).unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(steps_run.get(), 2);
    assert!(actor.has_pending_replay());
    let rest = actor.drain_replay(usize::MAX).unwrap();
    assert_eq!(rest.len(), 1);
    assert!(!rest[0].pending);
    assert_eq!(steps_run.get(), 3);
    assert!(!actor.has_pending_replay());
}

fn r14_text_scene(seed: u128, remote_typo: bool) -> Result<bool, CollabError> {
    let mut reg = PeerRegistry::new();
    let doc_id = DocumentId(Uuid::from_u128(seed));
    let peer = PeerId(50);
    let caps = EngineCapabilities {
        loro_enabled: false,
        yrs_enabled: true,
    };
    let cfg = |peer| EngineConfig {
        doc_id,
        codec: Codec::YrsV1,
        schema: COLLAB_SCHEMA_VERSION,
        epoch: 1,
        peer,
        manifest: Digest([0x67; 32]),
    };
    let org = |peer, g| LocalOrigin {
        doc_id,
        account_id: ActorId(Uuid::from_u128(9)),
        peer,
        action_group: Uuid::from_u128(g),
        source: ActionSource::UserEdit,
        role: DocumentRole::Owner,
    };
    let _ = peer;
    let lease = reg.allocate_exclusive(doc_id, "r14").unwrap();
    let me = lease.peer();
    let mut a = DocumentActor::open(cfg(me), caps, lease, InMemoryJournalStore::new()).unwrap();
    let n = EntityId(Uuid::from_u128(1));
    a.transact(
        org(me, 1),
        Intent::CreateNode {
            id: n,
            parent: None,
            index: Some(0),
            node_kind: "paragraph".into(),
            attrs: BTreeMap::new(),
        },
    )
    .unwrap();
    a.transact(
        org(me, 2),
        Intent::TextInsert {
            target: n,
            pos: 0,
            text: "hello".into(),
        },
    )
    .unwrap();
    let cp = a.checkpoint(Cut::Full).unwrap();
    let mut b = open_engine(cfg(PeerId(77)), caps).unwrap();
    b.restore(&cp).unwrap();
    let f1 = b
        .transact(
            org(PeerId(77), 1),
            Intent::TextInsert {
                target: n,
                pos: 5,
                text: "zz".into(),
            },
        )
        .unwrap();
    a.import(&f1.raw).unwrap();
    if remote_typo {
        let f2 = b
            .transact(
                org(PeerId(77), 2),
                Intent::TextDelete {
                    target: n,
                    pos: 5,
                    len: 2,
                },
            )
            .unwrap();
        a.import(&f2.raw).unwrap();
    }
    a.transact(
        org(me, 3),
        Intent::SetMetadata {
            key: "mine".into(),
            value: Some("v".into()),
        },
    )
    .unwrap();
    let store = a.close(&mut reg);
    let p = store.load_peer_state(doc_id).unwrap();
    let lease = reg
        .claim_existing(doc_id, p.peer, p.counter, "r14")
        .unwrap();
    let re = DocumentActor::open(cfg(me), caps, lease, store)?;
    Ok(re.project()?.metadata.contains_key("mine"))
}
#[test]
fn r14_independent_edit_after_remote_insert_reopens() {
    assert_eq!(r14_text_scene(0x5D14_0001, false), Ok(true));
}
#[test]
fn r14_independent_edit_after_remote_insert_and_delete_reopens() {
    assert_eq!(r14_text_scene(0x5D14_0002, true), Ok(true));
}

/// Honest peers only. D creates nodes; C sees them and adds one; C's change reaches A before
/// D's do. A keeps typing, the app saves a checkpoint, A reopens.
fn r14_honest(seed: u128, local_edits: u128) -> Result<(usize, bool), CollabError> {
    let mut reg = PeerRegistry::new();
    let doc_id = DocumentId(Uuid::from_u128(seed));
    let lease = reg.allocate_exclusive(doc_id, "a").unwrap();
    let me = lease.peer();
    let (cfg, caps, org) = yrs_fixture(seed, me);
    let mk = |n: u128| Intent::CreateNode {
        id: EntityId(Uuid::from_u128(n)),
        parent: None,
        index: None,
        node_kind: "paragraph".into(),
        attrs: BTreeMap::new(),
    };
    let (dc, _, d_org) = yrs_fixture(seed, PeerId(71));
    let (cc, _, c_org) = yrs_fixture(seed, PeerId(72));
    let mut d = open_engine(dc, caps).unwrap();
    let mut c = open_engine(cc, caps).unwrap();
    let mut d_frames = Vec::new();
    for i in 0..4u128 {
        let f = d
            .transact(
                LocalOrigin {
                    action_group: Uuid::from_u128(i + 1),
                    ..d_org
                },
                mk(100 + i),
            )
            .unwrap();
        c.import(&f.raw).unwrap();
        d_frames.push(f.raw);
    }
    let c_frame = c.transact(c_org, mk(200)).unwrap();
    let mut a = DocumentActor::open(cfg, caps, lease, InMemoryJournalStore::new()).unwrap();
    println!(
        "C's change pending: {}",
        a.import(&c_frame.raw).unwrap().pending
    );
    for i in 0..local_edits {
        a.transact(
            LocalOrigin {
                action_group: Uuid::from_u128(50 + i),
                ..org
            },
            mk(300 + i),
        )
        .unwrap();
    }
    println!("more work queued: {}", a.has_pending_replay());
    a.checkpoint(Cut::Full).unwrap();
    let store = a.close(&mut reg);
    let p = store.load_peer_state(doc_id).unwrap();
    let lease = reg.claim_existing(doc_id, p.peer, p.counter, "a").unwrap();
    let mut re = DocumentActor::open(cfg, caps, lease, store)?;
    for f in &d_frames {
        re.import(f).unwrap();
    }
    let nodes = re.project()?.nodes;
    Ok((
        nodes.len(),
        nodes.contains_key(&EntityId(Uuid::from_u128(200))),
    ))
}
#[test]
fn r14_honest_out_of_order_no_local_edits() {
    assert_eq!(r14_honest(0x5D14_0010, 0), Ok((5, true)));
}
#[test]
fn r14_honest_out_of_order_then_local_edits_reopens() {
    assert_eq!(r14_honest(0x5D14_0011, 6), Ok((11, true)));
}

/// Opens an actor on `store` as `peer`, with a registry of its own.
fn open_saved(
    codec: Codec,
    doc_seed: u128,
    peer: PeerId,
    store: InMemoryJournalStore,
) -> Result<DocumentActor<InMemoryJournalStore>, CollabError> {
    let (cfg, _, _) = yrs_fixture(doc_seed, peer);
    let caps = EngineCapabilities {
        loro_enabled: codec == Codec::LoroV1,
        yrs_enabled: codec == Codec::YrsV1,
    };
    let counter = store.load_peer_state(cfg.doc_id).map_or(0, |p| p.counter);
    let lease = PeerRegistry::new().claim_existing(cfg.doc_id, peer, counter, "saved")?;
    DocumentActor::open(EngineConfig { codec, ..cfg }, caps, lease, store)
}

fn paragraph(id: EntityId) -> Intent {
    Intent::CreateNode {
        id,
        parent: None,
        index: None,
        node_kind: "paragraph".into(),
        attrs: BTreeMap::new(),
    }
}

/// Yrs does not count deletions in its clock, so a closing edit that only deletes has the same
/// clock as the edit before it. It must be replayed all the same.
#[test]
fn an_edit_that_only_deletes_survives_reopening() {
    for (codec, seed) in [(Codec::YrsV1, 0x5D15_0001), (Codec::LoroV1, 0x5D15_0002)] {
        for checkpoint in [false, true] {
            let peer = PeerId(50);
            let (_, _, origin) = yrs_fixture(seed, peer);
            let n = EntityId(Uuid::from_u128(1));
            let mut a = open_saved(codec, seed, peer, InMemoryJournalStore::new()).unwrap();
            a.transact(origin, paragraph(n)).unwrap();
            let text = "hello".to_owned();
            a.transact(
                origin,
                Intent::TextInsert {
                    target: n,
                    pos: 0,
                    text,
                },
            )
            .unwrap();
            if checkpoint {
                a.checkpoint(Cut::Full).unwrap();
            }
            a.transact(
                origin,
                Intent::TextDelete {
                    target: n,
                    pos: 1,
                    len: 4,
                },
            )
            .unwrap();
            let saved = open_saved(codec, seed, peer, a.store().clone()).unwrap();
            assert_eq!(saved.project().unwrap().plain_text(n).unwrap(), "h");
        }
    }
}

/// A document larger than one network frame (1 MiB) still reopens, and an edit too large for a
/// frame is refused before it reaches the journal.
#[test]
fn large_documents_reopen_and_oversized_edits_are_refused() {
    for (codec, seed) in [(Codec::YrsV1, 0x5D15_0003), (Codec::LoroV1, 0x5D15_0004)] {
        let peer = PeerId(50);
        let (cfg, _, origin) = yrs_fixture(seed, peer);
        let n = EntityId(Uuid::from_u128(1));
        let mut a = open_saved(codec, seed, peer, InMemoryJournalStore::new()).unwrap();
        a.transact(origin, paragraph(n)).unwrap();
        let mut rng = 1u32;
        let mut text = |len: usize| -> String {
            (0..len)
                .map(|_| {
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    char::from(b'!' + (rng >> 24) as u8 % 90)
                })
                .collect()
        };
        let insert = |text| Intent::TextInsert {
            target: n,
            pos: 0,
            text,
        };
        for _ in 0..3 {
            a.transact(origin, insert(text(700_000))).unwrap();
        }
        let before = a.store().entries(cfg.doc_id).len();
        assert_eq!(
            a.transact(origin, insert(text(4_000_000))).err(),
            Some(CollabError::BudgetExceeded)
        );
        assert_eq!(a.store().entries(cfg.doc_id).len(), before);
        a.transact(origin, set_meta("after")).unwrap();
        a.checkpoint(Cut::Full).unwrap();
        let saved = open_saved(codec, seed, peer, a.store().clone()).unwrap();
        assert_eq!(saved.project().unwrap(), a.project().unwrap());
        assert_eq!(
            saved.project().unwrap().plain_text(n).unwrap().len(),
            2_100_000
        );
    }
}

/// When a colleague's change cannot be stored, the next local edit saves a checkpoint before it
/// is journaled, so it never builds on work the store does not have.
#[test]
fn an_unsaved_remote_change_is_saved_before_the_next_local_edit() {
    let seed = 0x5D15_0005;
    let peer = PeerId(50);
    let (_, caps, origin) = yrs_fixture(seed, peer);
    let (remote_cfg, _, remote_origin) = yrs_fixture(seed, PeerId(77));
    let mut remote = open_engine(remote_cfg, caps).unwrap();
    let theirs = remote.transact(remote_origin, set_meta("k")).unwrap();

    let mut a = open_saved(Codec::YrsV1, seed, peer, InMemoryJournalStore::new()).unwrap();
    a.store_mut().fail_next_remote = true;
    a.import(&theirs.raw).unwrap();
    assert!(a.has_unsaved_remote_changes());
    a.store_mut().fail_next_checkpoint = true;
    assert_eq!(
        a.transact(origin, set_meta("k")).err(),
        Some(CollabError::StorageFailed),
        "no edit is journaled while the change under it is not saved"
    );
    a.transact(origin, set_meta("k")).unwrap();
    assert!(!a.has_unsaved_remote_changes());
    let saved = open_saved(Codec::YrsV1, seed, peer, a.store().clone()).unwrap();
    assert_eq!(saved.project().unwrap(), a.project().unwrap());
}

/// Bad remote data in the store never blocks opening: it is dropped, counted and reported. Damage
/// to the document's own checkpoint is an error.
#[test]
fn bad_stored_remote_data_is_dropped_but_own_damage_is_reported() {
    for (codec, seed) in [(Codec::YrsV1, 0x5D15_0006), (Codec::LoroV1, 0x5D15_0007)] {
        let peer = PeerId(50);
        let (cfg, _, origin) = yrs_fixture(seed, peer);
        let mut a = open_saved(codec, seed, peer, InMemoryJournalStore::new()).unwrap();
        a.transact(origin, set_meta("mine")).unwrap();
        let mut cp = a.checkpoint(Cut::Full).unwrap();
        assert_eq!(a.dropped_remote_changes(), 0);

        let mut store = a.store().clone();
        store
            .append_remote(RemoteChange {
                doc_id: cfg.doc_id,
                epoch: 1,
                raw: vec![0xFF; 20],
            })
            .unwrap();
        cp.pending = Some(vec![0xFF; 20]);
        store
            .save_checkpoint_atomic(cfg.doc_id, cp.clone())
            .unwrap();
        store
            .append_remote(RemoteChange {
                doc_id: cfg.doc_id,
                epoch: 1,
                raw: vec![0xFE; 20],
            })
            .unwrap();
        let mut saved = open_saved(codec, seed, peer, store.clone()).unwrap();
        assert!(saved.project().unwrap().metadata.contains_key("mine"));
        assert_eq!(saved.dropped_remote_changes(), 2, "{codec:?}");
        assert!(saved.take_resync_request());
        assert!(!saved.take_resync_request(), "reported once");

        let half = cp.snapshot.len() / 2;
        cp.snapshot.truncate(half);
        store.save_checkpoint_atomic(cfg.doc_id, cp).unwrap();
        assert!(matches!(
            open_saved(codec, seed, peer, store).err(),
            Some(CollabError::CorruptInput { .. })
        ));
    }
}
