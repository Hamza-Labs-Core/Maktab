//! S05-02 offline journal (SQLite WAL + IndexedDB/OPFS), pending sidecar compaction,
//! quota exhaustion, two-tab leases, shallow epoch recovery, denial isolation, revocation,
//! and resync tests.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerRegistry;
use maktab_collab::open_engine;
use maktab_crypto::OsRandom;
use maktab_protocol::collab::{
    decode_frame, encode_frame, AckPayload, ActionSource, Codec, CollabError, Cut, Digest,
    EntityId, ErrorPayload, FrameBody, Intent, LocalOrigin, NeedPayload, NeedReason, OfferMetadata,
    PeerId, ResetPayload, ResetReason, SnapshotPayload, SyncState, SyncStatusLabel, WelcomePayload,
    WireErrorCode, WireLimits, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_sdk::collab::{
    build_recovery_diff, export_recovery_copy, guard_no_prefloor_import, reconcile_recovery_branch,
    reconnect_backoff_ms, select_intents_for_replay, ClientAction, ReceiptMap, SaveStatus,
    SyncClient,
};
use maktab_sdk::journal::indexed_db::{IdbResetFault, IndexedDbOpfsJournal, SharedIdbStore};
use maktab_sdk::journal::opfs::{InMemoryOpfs, OpfsBackend, SharedOpfs};
use maktab_sdk::journal::sqlite::{SqliteJournal, SqliteResetFault};
use maktab_sdk::journal::{
    CommittedRemoteRow, JournalCipherKey, JournalError, JournalScope, OfflineJournal, OutboxState,
};
use maktab_server::collab::{
    upload_and_verify_checkpoint, AuthSessionRef, AuthenticatedSession, CheckpointCutKind,
    CollabSocketSession, CompactionConfig, InMemoryCheckpointBlobStore, InMemoryRoomWalStore,
    RoomActor, RoomCipherKey, RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard, WsMessage,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use uuid::Uuid;

fn test_scope(seed: u128) -> JournalScope {
    JournalScope {
        account_id: ActorId(Uuid::from_u128(0xA100 + seed)),
        region: HomeRegion::MeKsa,
        doc_id: DocumentId(Uuid::from_u128(0xD100 + seed)),
    }
}

fn test_cipher_key() -> JournalCipherKey {
    JournalCipherKey::new(KeyId(Uuid::from_u128(0x7777)), [0x3Cu8; 32])
}

fn caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    }
}

fn editor_origin(scope: JournalScope, peer: PeerId) -> LocalOrigin {
    LocalOrigin {
        doc_id: scope.doc_id,
        account_id: scope.account_id,
        peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    }
}

#[test]
fn sqlite_wal_encrypted_journal_survives_restart_and_enforces_quota_and_tab_lease() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("collab_journal.sqlite");
    let sc = test_scope(1);
    let manifest = Digest([0x22; 32]);
    let tab1 = Uuid::from_u128(0x7AB1);
    let tab2 = Uuid::from_u128(0x7AB2);

    let mut reg = PeerRegistry::new();
    let lease1 = reg.allocate_exclusive(sc.doc_id, "tab1").unwrap();
    let peer1 = lease1.peer();

    let journal = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None)
        .expect("open sqlite wal");
    assert_eq!(journal.journal_mode().unwrap().to_lowercase(), "wal");

    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab1,
        caps(),
        lease1,
        journal,
    )
    .expect("open sync client");

    // Two-tab lease conflict: a second tab trying to acquire the writer lease fails!
    assert_eq!(
        client.journal_mut().acquire_writer_lease(sc, tab2),
        Err(JournalError::LeaseConflict)
    );

    // Offline edit: saved on device (Arabic: "حُفظ على الجهاز"), NOT synced yet!
    let node_id = EntityId(Uuid::from_u128(0xE001));
    let secret_text = "CANARY_SQLITE_تَقْرِير ٣ A1";
    let b1 = client
        .apply_local_edit(
            editor_origin(sc, peer1),
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: node_id,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: node_id,
                    pos: 0,
                    text: String::from(secret_text),
                },
            ]),
        )
        .expect("apply offline edit");
    assert_eq!(client.save_status(), SaveStatus::SavedOnDevice);
    assert_eq!(
        client.save_status().label().text(Locale::Ar),
        "حُفظ على الجهاز"
    );

    // Quota exhaustion surfaces unsaved state and blocks additional edits until storage recovers!
    client.journal_mut().set_quota_bytes(Some(16));
    let blocked = client.apply_local_edit(
        editor_origin(sc, peer1),
        Intent::SetMetadata {
            key: String::from("extra"),
            value: Some(String::from("too big")),
        },
    );
    assert_eq!(blocked.err(), Some(JournalError::QuotaExhausted));
    assert_eq!(client.save_status(), SaveStatus::UnsavedQuotaFull);
    // Even after quota frees up, edits stay blocked until caller acknowledges/clears unsaved state.
    client.journal_mut().set_quota_bytes(None);
    assert_eq!(
        client
            .apply_local_edit(
                editor_origin(sc, peer1),
                Intent::SetMetadata {
                    key: String::from("x"),
                    value: Some(String::from("y")),
                },
            )
            .err(),
        Some(JournalError::QuotaExhausted)
    );
    client.clear_quota_exhaustion();

    // Close cleanly, inspect raw SQLite + WAL files on disk -> ZERO plaintext text!
    let _closed = client.close(&mut reg);
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let raw = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(
            !raw.windows(secret_text.len())
                .any(|w| w == secret_text.as_bytes()),
            "SQLite WAL files must encrypt all journal payloads!"
        );
    }

    // Reopen from disk and confirm offline edit survived restart with exact Arabic text.
    let journal2 = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None)
        .expect("reopen sqlite wal");
    let lease2 = reg.claim_existing(sc.doc_id, peer1, 1, "tab1").unwrap();
    let mut reopened = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab1,
        caps(),
        lease2,
        journal2,
    )
    .expect("reopen sync client");
    assert_eq!(
        reopened
            .project_live()
            .unwrap()
            .plain_text(node_id)
            .as_deref(),
        Some(secret_text)
    );
    assert_eq!(reopened.outbox().len(), 1);

    // Server ACK alone keeps status as SavedOnDevice until the committed echo arrives!
    let _hello = reopened.begin_connect(1000, false).unwrap();
    let welcome = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(1),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 0,
            floor_lsn: 0,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    reopened.on_server_binary(&welcome, 1100, false).unwrap();
    assert_eq!(
        reopened.save_status(),
        SaveStatus::SavedOnDevice,
        "WELCOME with pending outbox must stay SavedOnDevice"
    );
    let b1_digest = Digest(maktab_crypto::sha256(&b1.raw));
    let ack = encode_frame(
        sc.doc_id,
        1,
        2,
        &FrameBody::Ack(AckPayload {
            op_id: b1.op_id,
            lsn: 1,
            sha256: b1_digest,
            vector: reopened.live_stamp().vector,
        }),
    )
    .unwrap();
    reopened.on_server_binary(&ack, 1200, false).unwrap();
    assert_eq!(
        reopened.save_status(),
        SaveStatus::SavedOnDevice,
        "ACK before committed echo must not report Synced prematurely"
    );

    // Deliver the committed echo (OFFER, UPDATE) at LSN 1 -> NOW transitions to Synced!
    let mut echo_offer = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        b1_digest,
        1,
    )
    .unwrap();
    echo_offer.lsn = Some(1);
    echo_offer.actor = Some(sc.account_id);
    let echo_o = encode_frame(sc.doc_id, 1, 3, &FrameBody::Offer(echo_offer)).unwrap();
    let echo_u = encode_frame(sc.doc_id, 1, 4, &FrameBody::Update(b1.raw)).unwrap();
    reopened.on_server_binary(&echo_o, 1250, false).unwrap();
    reopened.on_server_binary(&echo_u, 1251, false).unwrap();
    assert_eq!(reopened.save_status(), SaveStatus::Synced);
    assert_eq!(
        reopened.save_status().label().text(Locale::Ar),
        "تمت المزامنة"
    );
}

#[test]
fn indexed_db_opfs_recovers_orphans_detects_corruption_and_clears_pending_sidecar() {
    let sc = test_scope(2);
    let manifest = Digest([0x33; 32]);
    let opfs = InMemoryOpfs::new(None);
    let mut journal = IndexedDbOpfsJournal::new(opfs, test_cipher_key(), Arc::new(OsRandom));

    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "web-tab").unwrap();
    let peer = lease.peer();
    let tab = Uuid::from_u128(0x9001);

    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab,
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // 1. Simulate interrupted IDB transaction AFTER OPFS object was written & verified.
    client.journal_mut().fail_next_idb_commit = true;
    let failed = client.apply_local_edit(
        editor_origin(sc, peer),
        Intent::SetMetadata {
            key: String::from("orphan"),
            value: Some(String::from("CANARY_OPFS_SECRET")),
        },
    );
    assert_eq!(failed.err(), Some(JournalError::IoFailed));
    assert_eq!(client.outbox().len(), 0);
    assert_eq!(client.journal().opfs().file_count(), 1);
    // Orphan OPFS file is encrypted and reclaimed on crash recovery.
    assert!(!client
        .journal()
        .opfs()
        .all_raw_bytes()
        .windows("CANARY_OPFS_SECRET".len())
        .any(|w| w == b"CANARY_OPFS_SECRET"));
    let reclaimed = client.journal_mut().recover_unreferenced_opfs().unwrap();
    assert_eq!(reclaimed, 1);
    assert_eq!(client.journal().opfs().file_count(), 0);

    // 2. Pending B before A -> checkpoint preserves pending sidecar -> deliver A -> next checkpoint clears sidecar!
    let mut remote = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(99),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let r_origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: ActorId(Uuid::from_u128(0x99)),
        peer: PeerId(99),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let node_id = EntityId(Uuid::from_u128(0xE222));
    let batch_a = remote
        .transact(
            r_origin,
            Intent::CreateNode {
                id: node_id,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let batch_b = remote
        .transact(
            r_origin,
            Intent::TextInsert {
                target: node_id,
                pos: 0,
                text: String::from("after A"),
            },
        )
        .unwrap();

    // B10: `import_committed_checked` refuses out-of-order pending frame B (does NOT advance cursor).
    assert_eq!(
        client.import_committed_checked(1, 1, batch_b.op_id, &batch_b.raw),
        Err(WireErrorCode::NeedBase)
    );
    assert_eq!(client.committed_lsn(), 0);

    // Save a checkpoint with pending sidecar via a standalone engine into the journal, verify
    // the sidecar persists in OPFS, then deliver A + B in causal order and verify the next
    // checkpoint clears the pending sidecar (`None`)!
    let mut sidecar_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(88),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let pend_applied = sidecar_eng.import(&batch_b.raw).unwrap();
    assert!(pend_applied.pending);
    let cp_with_pending = sidecar_eng.checkpoint(Cut::Full).unwrap();
    assert!(
        cp_with_pending.pending.is_some(),
        "checkpoint with withheld predecessor A must carry pending sidecar B"
    );
    client
        .journal_mut()
        .save_committed_checkpoint_atomic(sc, 0, &cp_with_pending)
        .unwrap();
    let reloaded_cp = client
        .journal()
        .load_doc(sc)
        .unwrap()
        .unwrap()
        .committed_checkpoint
        .unwrap();
    assert!(
        reloaded_cp.pending.is_some(),
        "pending sidecar must persist durably in IndexedDB/OPFS journal"
    );

    // Deliver A then B -> next checkpoint clears sidecar (`None`)!
    client
        .import_committed_checked(1, 1, batch_a.op_id, &batch_a.raw)
        .unwrap();
    client
        .import_committed_checked(1, 2, batch_b.op_id, &batch_b.raw)
        .unwrap();
    let cp_cleared = client.persist_local_checkpoint().unwrap();
    assert!(
        cp_cleared.pending.is_none(),
        "next checkpoint after A and B arrive must clear pending sidecar"
    );
    assert_eq!(
        client
            .project_committed()
            .unwrap()
            .plain_text(node_id)
            .as_deref(),
        Some("after A")
    );

    // 3. Corrupt own checkpoint OPFS file -> reopening MUST surface CorruptStorage (never hidden!).
    journal = client.close(&mut reg);
    let files = journal.opfs().all_raw_bytes();
    assert!(!files.is_empty());
    let paths: Vec<String> = journal.opfs().list_files().unwrap();
    for p in paths {
        journal.opfs_mut().corrupt_file(&p);
    }
    assert_eq!(
        journal.load_doc(sc).err(),
        Some(JournalError::CorruptStorage)
    );
}

#[test]
fn shallow_epoch_reset_preserves_recovery_branch_reconciles_lost_ack_and_blocks_prefloor_import() {
    let sc = test_scope(3);
    let manifest = Digest([0x55; 32]);
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "desktop").unwrap();
    let old_peer = lease.peer();
    let tab = Uuid::from_u128(0x7003);

    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab,
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // Two offline edits made on epoch 1:
    // - op_acked_lost: actually committed on server before shallow cut, ACK was lost!
    // - op_unsent: never reached server before shallow cut!
    let n1 = EntityId(Uuid::from_u128(0xE301));
    let b_lost_ack = client
        .apply_local_edit(
            editor_origin(sc, old_peer),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let b_unsent = client
        .apply_local_edit(
            editor_origin(sc, old_peer),
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("تعديل غير مرسل"),
            },
        )
        .unwrap();

    // Server shallow-compacts to epoch 2 at floor_lsn = 5 (containing b_lost_ack already!).
    let mut server_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    server_eng.import(&b_lost_ack.raw).unwrap();
    let cut_frontier = server_eng.stamp().frontier;
    let mut shallow_cp = server_eng
        .checkpoint(Cut::Shallow {
            frontier: cut_frontier,
        })
        .unwrap();
    shallow_cp.at.epoch = 2;

    let reset = ResetPayload {
        reason: ResetReason::ShallowCompaction,
        current_epoch: 2,
        checkpoint_id: Uuid::from_u128(0xCC02),
        floor_lsn: 5,
    };
    let mut receipts = ReceiptMap::default();
    receipts.insert_found(b_lost_ack.op_id, 1, 5);

    let branch = client
        .complete_epoch_reset(
            &reset,
            shallow_cp,
            Uuid::from_u128(0xB202),
            20_000,
            &receipts,
            &mut reg,
        )
        .expect("complete shallow epoch reset");

    // Fresh PeerId allocated on epoch 2; full original outbox preserved for causal branch
    // reconstruction while lost-ACK op is marked reconciled and excluded from replay candidates!
    assert_eq!(client.epoch(), 2);
    assert_ne!(client.peer(), old_peer);
    assert_eq!(branch.reconciled_op_ids.get(&b_lost_ack.op_id), Some(&5));
    assert_eq!(branch.unsent_outbox.len(), 2);

    // NEVER import pre-floor or old-epoch bytes into the shallow epoch 2 document!
    assert_eq!(
        guard_no_prefloor_import(2, 5, 1, Some(3)),
        Err(WireErrorCode::StaleEpoch)
    );
    assert_eq!(
        client.import_committed_checked(1, 3, b_unsent.op_id, &b_unsent.raw),
        Err(WireErrorCode::StaleEpoch)
    );
    assert_eq!(
        client.import_committed_checked(2, 5, b_unsent.op_id, &b_unsent.raw),
        Err(WireErrorCode::StaleEpoch)
    );

    // Reviewed semantic diff + authorized replay with a FRESH op_id!
    let head_doc = client.project_live().unwrap();
    let diff = build_recovery_diff(&branch, &head_doc, DocumentRole::Editor, false, caps())
        .expect("build recovery diff");
    assert_eq!(diff.replay_candidates.len(), 1);
    assert_eq!(diff.replay_candidates[0].original_op_id, b_unsent.op_id);
    assert_eq!(
        diff.branch_semantic.plain_text(n1).as_deref(),
        Some("تعديل غير مرسل"),
        "full original outbox preserves causal CreateNode + TextInsert in branch reconstruction"
    );

    // Viewer cannot replay recovery branch (no recovery path bypasses authorization).
    let mut selected = BTreeSet::new();
    selected.insert(b_unsent.op_id);
    assert!(select_intents_for_replay(&diff, &selected, DocumentRole::Viewer, false).is_err());
    assert!(export_recovery_copy(&diff, sc.doc_id, false, false).is_err());

    let indexed = select_intents_for_replay(&diff, &selected, DocumentRole::Editor, false).unwrap();
    // D3: `b_unsent` sits at original index 1 in `branch.unsent_outbox` (after `b_acked` at 0);
    // `select_intents_for_replay` preserves the permanent index instead of renumbering to 0!
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].0, 1);
    let reapplied_ids = client
        .reapply_recovered_branch_selection(branch.branch_id, DocumentRole::Editor, indexed)
        .expect("reapply selected intents");
    assert_eq!(reapplied_ids.len(), 1);
    assert_ne!(
        reapplied_ids[0], b_unsent.op_id,
        "reapplied intent must get a fresh op_id"
    );
    assert_eq!(
        client.project_live().unwrap().plain_text(n1).as_deref(),
        Some("تعديل غير مرسل")
    );
}

#[test]
fn denial_isolation_revocation_purge_heartbeat_miss_and_backoff_cap() {
    let sc = test_scope(4);
    let manifest = Digest([0x66; 32]);
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "mobile").unwrap();
    let peer = lease.peer();
    let tab = Uuid::from_u128(0x7004);

    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab,
        caps(),
        lease,
        journal,
    )
    .unwrap();
    let _hello = client.begin_connect(1000, false).unwrap();
    let welcome = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(1),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 0,
            floor_lsn: 0,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    client.on_server_binary(&welcome, 1100, false).unwrap();

    // Two speculative edits: b1 denied -> BOTH b1 and dependent b2 are isolated!
    let b1 = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("locked"),
                value: Some(String::from("1")),
            },
        )
        .unwrap();
    let b2 = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("dependent"),
                value: Some(String::from("2")),
            },
        )
        .unwrap();

    let denied = encode_frame(
        sc.doc_id,
        1,
        2,
        &FrameBody::Error(ErrorPayload {
            op_id: Some(b1.op_id),
            code: WireErrorCode::Protected,
            retryable: false,
            policy_rev: Some(2),
        }),
    )
    .unwrap();
    client.on_server_binary(&denied, 1200, false).unwrap();
    let isolated = client.isolated_op_ids();
    assert!(isolated.contains(&b1.op_id));
    assert!(isolated.contains(&b2.op_id));
    assert!(client.project_live().unwrap().metadata.is_empty());

    // Heartbeat: 3 consecutive misses close the socket cleanly; backoff is jittered & capped at 30s.
    assert_eq!(client.on_timer(11_300).len(), 1); // ping 1
    assert_eq!(client.on_timer(21_400).len(), 1); // miss 1 -> ping 2
    assert_eq!(client.on_timer(31_500).len(), 1); // miss 2 -> ping 3
    let miss3 = client.on_timer(41_600); // miss 3 -> close!
    assert_eq!(miss3, vec![ClientAction::CloseSocket { retryable: true }]);
    for attempt in 0..12 {
        let d = reconnect_backoff_ms(attempt, 0xCAFE);
        assert!(d <= 30_000, "backoff must be capped at 30 s, got {d}");
    }

    // Revocation closes socket, purges protected cached data, and blocks further edits.
    let _hello2 = client.begin_connect(50_000, false).unwrap();
    let revoked = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Error(ErrorPayload {
            op_id: None,
            code: WireErrorCode::Revoked,
            retryable: false,
            policy_rev: Some(3),
        }),
    )
    .unwrap();
    let rev_actions = client.on_server_binary(&revoked, 50_100, true).unwrap();
    assert_eq!(
        rev_actions,
        vec![ClientAction::CloseSocket { retryable: false }]
    );
    assert_eq!(client.state(), SyncState::Revoked);
    assert_eq!(client.save_status(), SaveStatus::Revoked);
    assert_eq!(client.save_status().label(), SyncStatusLabel::AccessRevoked);
    assert_eq!(
        client
            .apply_local_edit(
                editor_origin(sc, peer),
                Intent::SetMetadata {
                    key: String::from("after_revoke"),
                    value: Some(String::from("nope")),
                },
            )
            .err(),
        Some(JournalError::Revoked)
    );
    let stored = client.journal().load_doc(sc).unwrap().unwrap();
    assert!(stored.revoked);
    assert!(stored.outbox.is_empty());
    assert!(stored.committed_checkpoint.is_none());

    // Verify NEED frame encoding sanity on gap detection.
    let need_frame = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Need(maktab_protocol::collab::NeedPayload {
            after_lsn: 0,
            vector: Vec::new(),
            reason: NeedReason::ResyncRequested,
        }),
    )
    .unwrap();
    let decoded = decode_frame(&need_frame, Some(sc.doc_id)).unwrap();
    assert!(matches!(decoded.body, FrameBody::Need(n) if n.reason == NeedReason::ResyncRequested));
}

// ---------------------------------------------------------------------------
// Review round 2 correctness & end-to-end regression tests
// (Items 12, 13, 16, 17, 18, 19, 20, 21, 24, 26, 27)
// ---------------------------------------------------------------------------

#[test]
fn epoch_reset_fault_injection_at_every_write_boundary_preserves_unsent_edits() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("reset_fault.sqlite");
    let sc = test_scope(12);
    let manifest = Digest([0x12; 32]);
    let tab1 = Uuid::from_u128(0x1201);

    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "reset-test").unwrap();
    let peer = lease.peer();
    let journal =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        tab1,
        caps(),
        lease,
        journal,
    )
    .unwrap();

    let n1 = EntityId(Uuid::from_u128(0xE120));
    let _ = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: n1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: n1,
                    pos: 0,
                    text: String::from("تعديل مهم لا يجوز فقدانه"),
                },
            ]),
        )
        .unwrap();

    let mut srv = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let mut shallow_cp = srv.checkpoint(Cut::Full).unwrap();
    shallow_cp.at.epoch = 2;
    let reset = ResetPayload {
        reason: ResetReason::ShallowCompaction,
        current_epoch: 2,
        checkpoint_id: Uuid::from_u128(0xCC12),
        floor_lsn: 3,
    };
    let receipts = ReceiptMap::default();

    // Inject a failure at EVERY write stage inside SQLite's atomic epoch reset!
    for stage in [
        SqliteResetFault::BeforeBranchInsert,
        SqliteResetFault::BeforeDocUpdate,
        SqliteResetFault::BeforeOutboxPrune,
        SqliteResetFault::BeforeCommit,
    ] {
        client.journal_mut().fail_reset_stage = Some(stage);
        assert!(
            client
                .complete_epoch_reset(
                    &reset,
                    shallow_cp.clone(),
                    Uuid::from_u128(0xBB12),
                    5_000,
                    &receipts,
                    &mut reg,
                )
                .is_err(),
            "stage {stage:?} must fail"
        );
        // Unsent edit MUST remain in BOTH live state AND durable SQLite storage!
        assert_eq!(client.epoch(), 1);
        assert_eq!(client.outbox().len(), 1);
        let persisted = client.journal().load_doc(sc).unwrap().unwrap();
        assert_eq!(persisted.epoch, 1);
        assert_eq!(persisted.outbox.len(), 1);
        assert!(client
            .journal()
            .load_recovery_branches(sc)
            .unwrap()
            .is_empty());
    }

    // Retry cleanly -> atomic transition succeeds, recovery branch holds the edit!
    let branch = client
        .complete_epoch_reset(
            &reset,
            shallow_cp.clone(),
            Uuid::from_u128(0xBB12),
            5_000,
            &receipts,
            &mut reg,
        )
        .expect("clean retry succeeds");
    assert_eq!(client.epoch(), 2);
    assert_eq!(branch.unsent_outbox.len(), 1);
    assert_eq!(
        client.journal().load_recovery_branches(sc).unwrap().len(),
        1
    );

    // Same per-stage fault injection on IndexedDbOpfsJournal!
    let sc_web = test_scope(112);
    let shared_opfs = SharedOpfs::new(None);
    let shared_idb = SharedIdbStore::new();
    let web_journal = IndexedDbOpfsJournal::open_shared(
        shared_opfs.clone(),
        shared_idb.clone(),
        test_cipher_key(),
        Arc::new(OsRandom),
    );
    let web_lease = reg.allocate_exclusive(sc_web.doc_id, "web-reset").unwrap();
    let web_peer = web_lease.peer();
    let mut web_client = SyncClient::open(
        sc_web,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1202),
        caps(),
        web_lease,
        web_journal,
    )
    .unwrap();
    web_client
        .apply_local_edit(
            editor_origin(sc_web, web_peer),
            Intent::SetMetadata {
                key: String::from("web_edit"),
                value: Some(String::from("survives")),
            },
        )
        .unwrap();
    for stage in [
        IdbResetFault::BeforeBranchOpfs,
        IdbResetFault::BeforeCheckpointOpfs,
        IdbResetFault::BeforeIdbCommit,
    ] {
        web_client.journal_mut().fail_reset_stage = Some(stage);
        assert!(web_client
            .complete_epoch_reset(
                &reset,
                shallow_cp.clone(),
                Uuid::from_u128(0xBB13),
                5_000,
                &receipts,
                &mut reg,
            )
            .is_err());
        assert_eq!(web_client.outbox().len(), 1);
        assert_eq!(
            web_client
                .journal()
                .load_doc(sc_web)
                .unwrap()
                .unwrap()
                .outbox
                .len(),
            1
        );
    }
    web_client
        .complete_epoch_reset(
            &reset,
            shallow_cp,
            Uuid::from_u128(0xBB13),
            5_000,
            &receipts,
            &mut reg,
        )
        .expect("web atomic reset succeeds");
    assert_eq!(
        web_client
            .journal()
            .load_recovery_branches(sc_web)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn shared_idb_opfs_reopen_preserves_edits_and_coordinates_leases_and_gc() {
    let sc = test_scope(13);
    let manifest = Digest([0x13; 32]);
    let opfs = SharedOpfs::new(None);
    let idb = SharedIdbStore::new();
    let mut reg = PeerRegistry::new();

    // Tab 1 writes an edit + leaves an orphan OPFS file, then drops WITHOUT calling close()!
    let lease1 = reg.allocate_exclusive(sc.doc_id, "tab1").unwrap();
    let peer1 = lease1.peer();
    let mut j1 = IndexedDbOpfsJournal::open_shared(
        opfs.clone(),
        idb.clone(),
        test_cipher_key(),
        Arc::new(OsRandom),
    );
    let mut c1 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1301),
        caps(),
        lease1,
        j1,
    )
    .unwrap();
    c1.apply_local_edit(
        editor_origin(sc, peer1),
        Intent::SetMetadata {
            key: String::from("k"),
            value: Some(String::from("saved_across_reopen")),
        },
    )
    .unwrap();
    c1.journal_mut().fail_next_idb_commit = true;
    assert!(c1
        .apply_local_edit(
            editor_origin(sc, peer1),
            Intent::SetMetadata {
                key: String::from("orphan"),
                value: Some(String::from("x")),
            },
        )
        .is_err());

    // Tab 2 tries to open while Tab 1's lease is active -> LeaseConflict!
    let mut j2 = IndexedDbOpfsJournal::open_shared(
        opfs.clone(),
        idb.clone(),
        test_cipher_key(),
        Arc::new(OsRandom),
    );
    assert_eq!(
        j2.acquire_writer_lease(sc, Uuid::from_u128(0x1302)),
        Err(JournalError::LeaseConflict)
    );

    // Tab 1 crashes (dropped without close!) and lease TTL expires -> fresh journal instance
    // takes over with bumped fence, GCs ONLY the 1 orphan (keeping the committed edit!), and
    // recovers the saved edit intact!
    drop(c1);
    idb.advance_clock_ms(20_000);
    j1 = IndexedDbOpfsJournal::open_shared(
        opfs.clone(),
        idb.clone(),
        test_cipher_key(),
        Arc::new(OsRandom),
    );
    assert_eq!(j1.recover_unreferenced_opfs().unwrap(), 1);
    assert_eq!(opfs.file_count(), 1);
    let mut reg2 = PeerRegistry::new();
    let lease2 = reg2.claim_existing(sc.doc_id, peer1, 1, "tab2").unwrap();
    let reopened = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1302),
        caps(),
        lease2,
        j1,
    )
    .expect("reopen fresh web journal on same persistent storage");
    assert_eq!(reopened.outbox().len(), 1);
    assert_eq!(
        reopened
            .project_live()
            .unwrap()
            .metadata
            .get("k")
            .map(String::as_str),
        Some("saved_across_reopen")
    );
}

#[test]
fn snapshot_install_barrier_buffers_later_pairs_and_rejects_stale_snapshot() {
    let sc = test_scope(16);
    let manifest = Digest([0x16; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "snap-client").unwrap();
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1601),
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // Build a server engine with edits at LSN 1 (snapshot H=1) and LSN 2 (H+1 arriving during fetch!).
    let mut srv = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(99),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let r_origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: ActorId(Uuid::from_u128(0x99)),
        peer: PeerId(99),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let _b1 = srv
        .transact(
            r_origin,
            Intent::SetMetadata {
                key: String::from("step1"),
                value: Some(String::from("in_snapshot")),
            },
        )
        .unwrap();
    let cp_h1 = srv.checkpoint(Cut::Full).unwrap();
    let b2 = srv
        .transact(
            r_origin,
            Intent::SetMetadata {
                key: String::from("step2"),
                value: Some(String::from("buffered_during_fetch")),
            },
        )
        .unwrap();

    let _ = client.begin_connect(1000, false).unwrap();
    let snap_payload = SnapshotPayload {
        checkpoint_id: Uuid::from_u128(0x5A01),
        at_lsn: 1,
        stamp: cp_h1.at.clone(),
        digest: Digest(maktab_crypto::sha256(&cp_h1.snapshot)),
        size: cp_h1.snapshot.len() as u64,
        manifest,
        pending_digest: None,
    };
    let snap_frame =
        encode_frame(sc.doc_id, 1, 1, &FrameBody::Snapshot(snap_payload.clone())).unwrap();
    let acts = client.on_server_binary(&snap_frame, 1010, false).unwrap();
    assert!(matches!(acts.first(), Some(ClientAction::FetchSnapshot(_))));

    // Pair H+1 (LSN 2) arrives BEFORE the snapshot finishes downloading!
    let mut o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap();
    o2.lsn = Some(2);
    o2.actor = Some(r_origin.account_id);
    let f2o = encode_frame(sc.doc_id, 1, 2, &FrameBody::Offer(o2)).unwrap();
    let f2u = encode_frame(sc.doc_id, 1, 3, &FrameBody::Update(b2.raw)).unwrap();
    client.on_server_binary(&f2o, 1020, false).unwrap();
    client.on_server_binary(&f2u, 1021, false).unwrap();
    // Barrier held LSN 2 without prematurely advancing committed_lsn!
    assert_eq!(client.committed_lsn(), 0);

    // Install verified snapshot at H=1 -> barrier restores H=1 AND replays buffered LSN 2 atomically!
    client
        .install_verified_snapshot(&snap_payload, cp_h1.clone())
        .expect("install snapshot with buffered tail");
    assert_eq!(client.committed_lsn(), 2);
    let doc = client.project_committed().unwrap();
    assert_eq!(
        doc.metadata.get("step1").map(String::as_str),
        Some("in_snapshot")
    );
    assert_eq!(
        doc.metadata.get("step2").map(String::as_str),
        Some("buffered_during_fetch")
    );

    // Stale snapshot completion at H=1 when client is already at LSN 2 MUST be rejected!
    assert_eq!(
        client.install_verified_snapshot(&snap_payload, cp_h1),
        Err(JournalError::CorruptStorage)
    );
    assert_eq!(client.committed_lsn(), 2);
}

#[test]
fn failed_remote_import_preserves_cursor_and_outbox_and_requests_resync() {
    let sc = test_scope(17);
    let manifest = Digest([0x17; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "bad-import").unwrap();
    let peer = lease.peer();
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1701),
        caps(),
        lease,
        journal,
    )
    .unwrap();
    let b_local = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("mine"),
                value: Some(String::from("keep_me")),
            },
        )
        .unwrap();

    let _ = client.begin_connect(1000, false).unwrap();
    let welcome = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(1),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 1,
            floor_lsn: 0,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    client.on_server_binary(&welcome, 1010, false).unwrap();

    // Server delivers corrupt/garbage CRDT bytes claiming the SAME op_id as our local edit at LSN 1!
    let corrupt_raw = b"NOT_VALID_LORO_BYTES_AT_ALL".to_vec();
    let mut bad_offer = OfferMetadata::from_parts(
        b_local.op_id,
        peer,
        b_local.base.clone(),
        b"{}".to_vec(),
        corrupt_raw.len(),
        Digest(maktab_crypto::sha256(&corrupt_raw)),
        1,
    )
    .unwrap();
    bad_offer.lsn = Some(1);
    bad_offer.actor = Some(sc.account_id);
    let fo = encode_frame(sc.doc_id, 1, 2, &FrameBody::Offer(bad_offer)).unwrap();
    let fu = encode_frame(sc.doc_id, 1, 3, &FrameBody::Update(corrupt_raw)).unwrap();
    client.on_server_binary(&fo, 1020, false).unwrap();
    let actions = client.on_server_binary(&fu, 1021, false).unwrap();

    // Cursor MUST NOT advance, local outbox MUST NOT be removed, and NEED(ResyncRequested) is emitted!
    assert_eq!(client.committed_lsn(), 0);
    assert_eq!(client.outbox().len(), 1);
    assert_eq!(
        client.journal().load_doc(sc).unwrap().unwrap().outbox.len(),
        1
    );
    assert_eq!(
        client
            .journal()
            .load_doc(sc)
            .unwrap()
            .unwrap()
            .committed_lsn,
        0
    );
    let sent_need = actions.iter().any(|a| {
        if let ClientAction::SendBinary(b) = a {
            matches!(
                decode_frame(b, Some(sc.doc_id)).map(|f| f.body),
                Ok(FrameBody::Need(n)) if n.after_lsn == 0 && n.reason == NeedReason::ResyncRequested
            )
        } else {
            false
        }
    });
    assert!(
        sent_need,
        "failed import must emit NEED(ResyncRequested) from last applied LSN"
    );
}

#[test]
fn sqlite_writer_helper_subprocess() {
    let Ok(db_path) = std::env::var("MAKTAB_SQLITE_LOCK_TEST_DB") else {
        return;
    };
    let sc = test_scope(18);
    let manifest = Digest([0x18; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "proc1").unwrap();
    let peer = lease.peer();
    let journal = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None)
        .expect("subprocess open sqlite");
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1801),
        caps(),
        lease,
        journal,
    )
    .expect("subprocess acquire lease");
    client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("proc1_key"),
                value: Some(String::from("CRASH_SURVIVOR_تقرير")),
            },
        )
        .expect("subprocess write edit");
    println!("LOCKED");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    // Abnormal exit without calling close() or dropping locks!
    std::process::exit(99);
}

#[test]
fn sqlite_two_process_competing_writer_and_abnormal_exit_lease_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("multiprocess.sqlite");
    let sc = test_scope(18);
    let manifest = Digest([0x18; 32]);

    let exe = std::env::current_exe().expect("current test binary");
    let mut child = Command::new(exe)
        .args(["--exact", "sqlite_writer_helper_subprocess", "--nocapture"])
        .env("MAKTAB_SQLITE_LOCK_TEST_DB", &db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn competing writer subprocess");

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    loop {
        ready_line.clear();
        let n = reader.read_line(&mut ready_line).unwrap();
        assert!(n > 0, "subprocess exited before signalling LOCKED");
        if ready_line.trim() == "LOCKED" {
            break;
        }
    }

    // 1. While subprocess 1 is alive, a second writer opening the SAME DB MUST get LeaseConflict!
    let mut competing =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    assert_eq!(
        competing.acquire_writer_lease(sc, Uuid::from_u128(0x1802)),
        Err(JournalError::LeaseConflict)
    );
    drop(competing);

    // 2. Tell subprocess 1 to exit abnormally (exit code 99, no close(), lease still in SQLite!).
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "CRASH");
    }
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(99));

    // 3. Fresh SqliteJournal instance takes over cleanly with bumped lease_fence >= 2,
    //    preserves subprocess 1's saved edit, and writes a new edit!
    let mut reg = PeerRegistry::new();
    let journal2 =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let pre = journal2.load_doc(sc).unwrap().unwrap();
    assert_eq!(pre.lease_fence, 1);
    let lease2 = reg
        .claim_existing(sc.doc_id, pre.peer, pre.peer_counter, "proc2")
        .unwrap();
    let peer2 = lease2.peer();
    let mut recovered = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1802),
        caps(),
        lease2,
        journal2,
    )
    .expect("must recover lease after abnormal exit of prior writer process");
    assert_eq!(recovered.journal().active_lease_fence(sc), Some(2));
    assert_eq!(
        recovered
            .project_live()
            .unwrap()
            .metadata
            .get("proc1_key")
            .map(String::as_str),
        Some("CRASH_SURVIVOR_تقرير")
    );
    recovered
        .apply_local_edit(
            editor_origin(sc, peer2),
            Intent::SetMetadata {
                key: String::from("proc2_key"),
                value: Some(String::from("after_takeover")),
            },
        )
        .expect("new writer commits cleanly under bumped lease_fence");
}

#[test]
fn sqlite_ungraceful_crash_restart_reopens_fresh_journal_instance() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ungraceful.sqlite");
    let sc = test_scope(27);
    let manifest = Digest([0x27; 32]);
    let mut reg = PeerRegistry::new();
    let lease1 = reg.allocate_exclusive(sc.doc_id, "crasher").unwrap();
    let peer1 = lease1.peer();

    let journal1 =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut c1 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x2701),
        caps(),
        lease1,
        journal1,
    )
    .unwrap();
    c1.apply_local_edit(
        editor_origin(sc, peer1),
        Intent::SetMetadata {
            key: String::from("ungraceful"),
            value: Some(String::from("survived")),
        },
    )
    .unwrap();
    // Drop WITHOUT calling `close()` (simulates crash without lease release)!
    drop(c1);

    let journal2 =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut reg2 = PeerRegistry::new();
    let lease2 = reg2
        .claim_existing(sc.doc_id, peer1, 1, "reopened")
        .unwrap();
    let c2 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x2702),
        caps(),
        lease2,
        journal2,
    )
    .expect("brand-new journal instance reopens cleanly after ungraceful drop");
    assert_eq!(c2.outbox().len(), 1);
    assert_eq!(
        c2.project_live()
            .unwrap()
            .metadata
            .get("ungraceful")
            .map(String::as_str),
        Some("survived")
    );
}

#[test]
fn client_handles_server_need_missing_base_by_preserving_recovery_branch() {
    let sc = test_scope(19);
    let manifest = Digest([0x19; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "need-base").unwrap();
    let peer = lease.peer();
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x1901),
        caps(),
        lease,
        journal,
    )
    .unwrap();
    client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("pre_compact"),
                value: Some(String::from("must_not_stick")),
            },
        )
        .unwrap();

    let _ = client.begin_connect(1000, false).unwrap();
    let welcome = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(1),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 0,
            floor_lsn: 0,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    client.on_server_binary(&welcome, 1010, false).unwrap();

    // Server responds with NEED(MissingBase) when client's base cannot be rebased directly.
    let need_frame = encode_frame(
        sc.doc_id,
        1,
        2,
        &FrameBody::Need(NeedPayload {
            after_lsn: 0,
            vector: Vec::new(),
            reason: NeedReason::MissingBase,
        }),
    )
    .unwrap();
    client.on_server_binary(&need_frame, 1020, false).unwrap();

    // Stuck offline edit MUST move into an encrypted recovery branch (not loop forever)!
    assert_eq!(client.state(), SyncState::Recovering);
    assert_eq!(client.save_status(), SaveStatus::RecoveryRequired);
    let branches = client.journal().load_recovery_branches(sc).unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].unsent_outbox.len(), 1);
}

#[test]
fn save_status_is_truthful_across_welcome_ack_rejection_and_reset() {
    let sc = test_scope(20);
    let manifest = Digest([0x20; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "truthful").unwrap();
    let peer = lease.peer();
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x2001),
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // Offline even with empty outbox is NEVER Synced!
    assert_eq!(client.save_status(), SaveStatus::SavedOnDevice);

    let b1 = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let _ = client.begin_connect(1000, false).unwrap();
    let welcome = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(1),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 0,
            floor_lsn: 0,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    client.on_server_binary(&welcome, 1010, false).unwrap();
    assert_eq!(client.save_status(), SaveStatus::SavedOnDevice);

    // Bad-digest ACK MUST fail closed (never flip to Synced)!
    let bad_ack = encode_frame(
        sc.doc_id,
        1,
        2,
        &FrameBody::Ack(AckPayload {
            op_id: b1.op_id,
            lsn: 1,
            sha256: Digest([0xFF; 32]),
            vector: Vec::new(),
        }),
    )
    .unwrap();
    assert_eq!(
        client.on_server_binary(&bad_ack, 1020, false).err(),
        Some(JournalError::CorruptStorage)
    );
    assert_eq!(client.save_status(), SaveStatus::SavedOnDevice);

    // Rejected edit MUST show EditRejected in EN & AR, NEVER Synced!
    let denied = encode_frame(
        sc.doc_id,
        1,
        3,
        &FrameBody::Error(ErrorPayload {
            op_id: Some(b1.op_id),
            code: WireErrorCode::Protected,
            retryable: false,
            policy_rev: Some(2),
        }),
    )
    .unwrap();
    client.on_server_binary(&denied, 1030, false).unwrap();
    assert_eq!(client.save_status(), SaveStatus::EditRejected);
    assert_eq!(
        client.save_status().label().text(Locale::En),
        SyncStatusLabel::EditRejected.text(Locale::En)
    );
    assert_eq!(
        client.save_status().label().text(Locale::Ar),
        SyncStatusLabel::EditRejected.text(Locale::Ar)
    );

    // RESET before saving recovery branch MUST show RecoveryPending (EpochResetPending), NOT RecoveryRequired!
    let reset_frame = encode_frame(
        sc.doc_id,
        2,
        4,
        &FrameBody::Reset(ResetPayload {
            reason: ResetReason::ShallowCompaction,
            current_epoch: 2,
            checkpoint_id: Uuid::from_u128(0xCC20),
            floor_lsn: 5,
        }),
    )
    .unwrap();
    client.on_server_binary(&reset_frame, 1040, false).unwrap();
    assert_eq!(client.save_status(), SaveStatus::RecoveryPending);
    assert_eq!(
        client.save_status().label(),
        SyncStatusLabel::EpochResetPending
    );
}

#[test]
fn receipt_lookup_unavailable_blocks_replay_and_preserves_full_causal_branch() {
    let sc = test_scope(21);
    let manifest = Digest([0x21; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "receipt-test").unwrap();
    let peer = lease.peer();
    let journal =
        SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x2101),
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // Causally dependent pair: b1 creates paragraph, b2 inserts text into b1's paragraph!
    let n1 = EntityId(Uuid::from_u128(0xE210));
    let b1 = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::CreateNode {
                id: n1,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let b2 = client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::TextInsert {
                target: n1,
                pos: 0,
                text: String::from("نص معتمد على العقدة"),
            },
        )
        .unwrap();

    let mut srv = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let mut shallow_cp = srv.checkpoint(Cut::Full).unwrap();
    shallow_cp.at.epoch = 2;
    let reset = ResetPayload {
        reason: ResetReason::ShallowCompaction,
        current_epoch: 2,
        checkpoint_id: Uuid::from_u128(0xCC21),
        floor_lsn: 2,
    };

    // During reset, receipt lookup for b2 is UNAVAILABLE while b1 is FOUND!
    let mut receipts = ReceiptMap::default();
    receipts.insert_found(b1.op_id, 1, 2);
    receipts.insert_unavailable(b2.op_id, 1);

    let mut branch = client
        .complete_epoch_reset(
            &reset,
            shallow_cp,
            Uuid::from_u128(0xBB21),
            10_000,
            &receipts,
            &mut reg,
        )
        .unwrap();
    // Full branch keeps BOTH b1 & b2 so semantic reconstruction reproduces b2's text cleanly!
    assert_eq!(branch.unsent_outbox.len(), 2);
    assert!(branch.unreconciled_op_ids.contains(&b2.op_id));

    let head_doc = client.project_live().unwrap();
    let diff =
        build_recovery_diff(&branch, &head_doc, DocumentRole::Editor, false, caps()).unwrap();
    assert_eq!(
        diff.branch_semantic.plain_text(n1).as_deref(),
        Some("نص معتمد على العقدة")
    );

    // Attempting to replay b2 while receipt is Unavailable MUST fail closed!
    let mut sel = BTreeSet::new();
    sel.insert(b2.op_id);
    assert_eq!(
        select_intents_for_replay(&diff, &sel, DocumentRole::Editor, false),
        Err(CollabError::StorageFailed)
    );

    // Once receipt oracle returns Absent for b2, re-reconciling unlocks safe replay!
    let mut online_receipts = ReceiptMap::default();
    online_receipts.insert_found(b1.op_id, 1, 2);
    reconcile_recovery_branch(&mut branch, &online_receipts);
    assert!(branch.unreconciled_op_ids.is_empty());
    let diff2 =
        build_recovery_diff(&branch, &head_doc, DocumentRole::Editor, false, caps()).unwrap();
    let intents = select_intents_for_replay(&diff2, &sel, DocumentRole::Editor, false).unwrap();
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].0, 1);
}

#[test]
fn sqlite_real_disk_full_maps_to_quota_and_post_commit_refresh_preserves_counter() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("disk_full.sqlite");
    let sc = test_scope(24);
    let manifest = Digest([0x24; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg.allocate_exclusive(sc.doc_id, "disk-full").unwrap();
    let peer = lease.peer();

    let journal =
        SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0x2401),
        caps(),
        lease,
        journal,
    )
    .unwrap();

    // 1. Post-commit size refresh failure MUST NOT fail the write or roll back peer_counter!
    client.journal_mut().fail_next_size_refresh = true;
    client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("committed_ok")),
            },
        )
        .expect("post-commit cache refresh failure must not fail committed write");
    assert_eq!(client.peer_counter(), 1);
    assert_eq!(client.outbox().len(), 1);

    // 2. Real SQLITE_FULL via `PRAGMA max_page_count` maps to JournalError::QuotaExhausted!
    // Use a 32 KiB value (within the 64 KiB D5 server-broadcast OFFER budget, yet far larger
    // than 1 SQLite 4 KiB page) so the write reaches SQLite and triggers real SQLITE_FULL.
    client.journal_mut().set_max_page_count(1).unwrap();
    let big_value = "X".repeat(32 * 1024);
    let res = client.apply_local_edit(
        editor_origin(sc, peer),
        Intent::SetMetadata {
            key: String::from("huge"),
            value: Some(big_value),
        },
    );
    assert_eq!(res.err(), Some(JournalError::QuotaExhausted));
    assert_eq!(client.save_status(), SaveStatus::UnsavedQuotaFull);
    // Counter was NOT incremented on the failed SQLITE_FULL write.
    assert_eq!(client.peer_counter(), 1);
}

#[test]
fn three_real_sdk_clients_over_encoded_sockets_with_reconnects_converge_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let sc_room = RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x2601)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2602)),
        doc_id: DocumentId(Uuid::from_u128(0x2603)),
        region: HomeRegion::MeKsa,
    };
    let manifest = Digest([0x26; 32]);
    let room_key = RoomCipherKey::new(sc_room.region, KeyId(Uuid::from_u128(0xD260)), [0x6Au8; 32]);
    let mut gen_eng = open_engine(
        EngineConfig {
            doc_id: sc_room.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();
    let blobs = InMemoryCheckpointBlobStore::new();
    let cp_id = Uuid::from_u128(0x8260);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &room_key,
        &OsRandom,
        sc_room,
        cp_id,
        0,
        &gen_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(10_000);
    wal.create_room(
        RoomRow {
            scope: sc_room,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: Some(cp_id),
            prev_checkpoint_id: None,
            manifest_digest: manifest,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            policy_rev: 1,
            writer_fence: 0,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: false,
        },
        cp_rec,
    )
    .unwrap();
    let mut room = RoomActor::open(
        sc_room,
        Uuid::from_u128(0x9260),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        room_key,
        caps(),
    )
    .unwrap();

    let mut reg = PeerRegistry::new();
    let mk_client = |idx: u128, reg: &mut PeerRegistry| {
        let db = dir.path().join(format!("c{idx}.sqlite"));
        let j_scope = JournalScope {
            account_id: ActorId(Uuid::from_u128(0xA260 + idx)),
            region: sc_room.region,
            doc_id: sc_room.doc_id,
        };
        let lease = reg
            .allocate_exclusive(sc_room.doc_id, format!("client-{idx}"))
            .unwrap();
        let peer = lease.peer();
        let j = SqliteJournal::open(&db, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let client = SyncClient::open(
            j_scope,
            Codec::LoroV1,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0x7260 + idx),
            caps(),
            lease,
            j,
        )
        .unwrap();
        let sess = AuthenticatedSession {
            session_id: Uuid::from_u128(0x5260 + idx),
            scope: sc_room,
            request_region: sc_room.region,
            actor_id: j_scope.account_id,
            role: DocumentRole::Editor,
            bound_peer: peer,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            expires_at_ms: None,
            auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_2600 + idx)),
            tile_only: false,
            revoked: false,
        };
        (db, j_scope, sess, client)
    };

    let (db1, sc1, sess1, mut c1) = mk_client(1, &mut reg);
    let (db2, sc2, sess2, mut c2) = mk_client(2, &mut reg);
    let (db3, sc3, sess3, mut c3) = mk_client(3, &mut reg);

    // Helper: drive encoded binary messages between one SyncClient and its CollabSocketSession.
    let exchange = |client: &mut SyncClient<SqliteJournal>,
                    sock: &mut CollabSocketSession,
                    room: &mut RoomActor<
        InMemoryRoomWalStore,
        InMemoryCheckpointBlobStore,
        TestRoomPolicyGuard,
    >,
                    frames: Vec<Vec<u8>>,
                    now: u64| {
        for f in frames {
            let replies = sock.on_message(WsMessage::Binary(f), now, room, &OsRandom);
            for msg in replies {
                if let WsMessage::Binary(b) = msg {
                    let _ = client.on_server_binary(&b, now + 1, false).unwrap();
                }
            }
        }
    };
    let drain = |client: &mut SyncClient<SqliteJournal>,
                 sock: &mut CollabSocketSession,
                 room: &mut RoomActor<
        InMemoryRoomWalStore,
        InMemoryCheckpointBlobStore,
        TestRoomPolicyGuard,
    >,
                 now: u64| {
        for msg in sock.flush_room_queue(room) {
            if let WsMessage::Binary(b) = msg {
                let _ = client.on_server_binary(&b, now, false).unwrap();
            }
        }
    };

    // Connect all 3 clients via encoded HELLO -> WELCOME frames.
    let mut sock1 = CollabSocketSession::new(sess1.clone(), 10_000);
    let mut sock2 = CollabSocketSession::new(sess2.clone(), 10_000);
    let mut sock3 = CollabSocketSession::new(sess3.clone(), 10_000);
    let h1 = c1.begin_connect(10_000, true).unwrap();
    let h2 = c2.begin_connect(10_000, true).unwrap();
    let h3 = c3.begin_connect(10_000, true).unwrap();
    exchange(&mut c1, &mut sock1, &mut room, vec![h1], 10_000);
    exchange(&mut c2, &mut sock2, &mut room, vec![h2], 10_000);
    exchange(&mut c3, &mut sock3, &mut room, vec![h3], 10_000);

    // Client 1 creates Arabic/Latin mixed paragraph and flushes over encoded binary frames.
    let node_id = EntityId(Uuid::from_u128(0xE260));
    c1.apply_local_edit(
        editor_origin(sc1, c1.peer()),
        Intent::Compound(vec![
            Intent::CreateNode {
                id: node_id,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
            Intent::TextInsert {
                target: node_id,
                pos: 0,
                text: String::from("تَقْرِير ٣ A1"),
            },
        ]),
    )
    .unwrap();
    let f1 = c1.flush_pending_offers().unwrap();
    exchange(&mut c1, &mut sock1, &mut room, f1, 10_100);
    drain(&mut c1, &mut sock1, &mut room, 10_110);
    drain(&mut c2, &mut sock2, &mut room, 10_110);
    drain(&mut c3, &mut sock3, &mut room, 10_110);

    // Client 2 disconnects, makes an offline edit, reconnects with SAME peer on a NEW socket!
    let _ = sock2.on_message(WsMessage::Close, 10_200, &mut room, &OsRandom);
    c2.on_disconnect();
    c2.apply_local_edit(
        editor_origin(sc2, c2.peer()),
        Intent::TextInsert {
            target: node_id,
            pos: 0,
            text: String::from("مُلَخَّص "),
        },
    )
    .unwrap();
    // Client 3 concurrently edits while client 2 is offline!
    c3.apply_local_edit(
        editor_origin(sc3, c3.peer()),
        Intent::TextInsert {
            target: node_id,
            pos: "تَقْرِير ٣ A1".chars().count() as u32,
            text: String::from(" [نِهَائِي]"),
        },
    )
    .unwrap();
    let f3 = c3.flush_pending_offers().unwrap();
    exchange(&mut c3, &mut sock3, &mut room, f3, 10_250);

    // Reconnect client 2 on a fresh socket with the SAME peer -> receives LSN 2, then flushes offline edit!
    let mut sess2_reconn = sess2;
    sess2_reconn.session_id = Uuid::from_u128(0x5269);
    let mut sock2b = CollabSocketSession::new(sess2_reconn, 10_300);
    let h2b = c2.begin_connect(10_300, false).unwrap();
    exchange(&mut c2, &mut sock2b, &mut room, vec![h2b], 10_300);
    let f2 = c2.flush_pending_offers().unwrap();
    exchange(&mut c2, &mut sock2b, &mut room, f2, 10_350);

    // Drain all broadcasts to all 3 clients!
    drain(&mut c1, &mut sock1, &mut room, 10_400);
    drain(&mut c2, &mut sock2b, &mut room, 10_400);
    drain(&mut c3, &mut sock3, &mut room, 10_400);

    let expected_digest = room.project().unwrap().canonical_digest();
    assert_eq!(c1.save_status(), SaveStatus::Synced);
    assert_eq!(c2.save_status(), SaveStatus::Synced);
    assert_eq!(c3.save_status(), SaveStatus::Synced);
    assert_eq!(
        c1.project_live().unwrap().canonical_digest(),
        expected_digest
    );
    assert_eq!(
        c2.project_live().unwrap().canonical_digest(),
        expected_digest
    );
    assert_eq!(
        c3.project_live().unwrap().canonical_digest(),
        expected_digest
    );

    // Restart all 3 clients from their saved encrypted SQLite journals (ungraceful drop!)
    // and confirm saved copies match live views and server projection bit-for-bit!
    let peers = [
        (db1, sc1, c1.peer(), c1.peer_counter()),
        (db2, sc2, c2.peer(), c2.peer_counter()),
        (db3, sc3, c3.peer(), c3.peer_counter()),
    ];
    drop(c1);
    drop(c2);
    drop(c3);

    let mut reg2 = PeerRegistry::new();
    for (idx, (db, sc, peer, ctr)) in peers.into_iter().enumerate() {
        let j = SqliteJournal::open(&db, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let lease = reg2
            .claim_existing(sc.doc_id, peer, ctr, format!("reopen-{idx}"))
            .unwrap();
        let reopened = SyncClient::open(
            sc,
            Codec::LoroV1,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0x8260 + idx as u128),
            caps(),
            lease,
            j,
        )
        .unwrap();
        assert_eq!(
            reopened.project_live().unwrap().canonical_digest(),
            expected_digest
        );
        assert_eq!(
            reopened.project_committed().unwrap().canonical_digest(),
            expected_digest
        );
    }
}

// ---------------------------------------------------------------------------
// Correctness re-review regression tests: C1, C2, C3, C4, C5, C11, C12, C16
// ---------------------------------------------------------------------------

#[test]
fn c1_recovery_branches_across_restart_never_overwrite_earlier_unsent_work() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("c1.sqlite");
    let sc = test_scope(301);
    let manifest = Digest([0xC1; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("tab1"))
        .unwrap();
    let peer = lease.peer();

    let j1 = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut c1 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC101),
        caps(),
        lease,
        j1,
    )
    .unwrap();
    c1.apply_local_edit(
        editor_origin(sc, peer),
        Intent::SetMetadata {
            key: String::from("branch_a"),
            value: Some(String::from("unsent_a")),
        },
    )
    .unwrap();
    let need_a = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Need(NeedPayload {
            after_lsn: 0,
            vector: Vec::new(),
            reason: NeedReason::MissingBase,
        }),
    )
    .unwrap();
    c1.on_server_binary(&need_a, 1_000, false).unwrap();
    let branch_a = c1.last_recovery_branch().unwrap().clone();
    let ctr = c1.peer_counter();
    let _ = c1.close(&mut reg);

    // Restart client with a brand-new SyncClient on the SAME journal, make edit B,
    // and trigger a SECOND MissingBase recovery -> MUST NOT overwrite branch A!
    let lease2 = reg
        .claim_existing(sc.doc_id, peer, ctr, String::from("tab2"))
        .unwrap();
    let j2 = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut c2 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC102),
        caps(),
        lease2,
        j2,
    )
    .unwrap();
    c2.apply_local_edit(
        editor_origin(sc, peer),
        Intent::SetMetadata {
            key: String::from("branch_b"),
            value: Some(String::from("unsent_b")),
        },
    )
    .unwrap();
    let need_b = encode_frame(
        sc.doc_id,
        1,
        1,
        &FrameBody::Need(NeedPayload {
            after_lsn: 0,
            vector: Vec::new(),
            reason: NeedReason::MissingBase,
        }),
    )
    .unwrap();
    c2.on_server_binary(&need_b, 2_000, false).unwrap();
    let branch_b = c2.last_recovery_branch().unwrap().clone();

    assert_ne!(
        branch_a.branch_id, branch_b.branch_id,
        "C1: recovery branch IDs after restart must be unique"
    );
    let branches = c2.journal().load_recovery_branches(sc).unwrap();
    assert_eq!(
        branches.len(),
        2,
        "C1: both recovery branch A and branch B must be preserved"
    );
    assert!(
        branches.iter().any(|b| b.branch_id == branch_a.branch_id),
        "C1: branch A was overwritten by branch B"
    );
    // Explicit collision check: re-saving an existing branch_id MUST be rejected, not silently replaced.
    assert!(
        c2.journal_mut()
            .save_recovery_branch(sc, &branch_a)
            .is_err(),
        "C1: duplicate recovery branch_id must be rejected"
    );
}

#[test]
fn c2_fresh_client_installs_non_empty_genesis_snapshot_at_lsn_zero() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(302);
    let manifest = Digest([0xC2; 32]);
    let room_scope = RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x9002)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x9102)),
        doc_id: sc.doc_id,
        region: sc.region,
    };
    let key = RoomCipherKey::new(sc.region, KeyId(Uuid::from_u128(0xD202)), [0x22; 32]);

    // Build a NON-EMPTY genesis checkpoint at LSN 0 (published document with Arabic + Latin text!).
    let mut gen_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let gen_node = EntityId(Uuid::from_u128(0xE202));
    gen_eng
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: sc.account_id,
                peer: PeerId(1),
                action_group: Uuid::nil(),
                source: ActionSource::Import,
                role: DocumentRole::Owner,
            },
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: gen_node,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: gen_node,
                    pos: 0,
                    text: String::from("Published genesis تَقْرِير"),
                },
            ]),
        )
        .unwrap();
    let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();
    let expected_digest = gen_eng.project().unwrap().canonical_digest();

    let blobs = InMemoryCheckpointBlobStore::new();
    let cp_id = Uuid::from_u128(0x8202);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        room_scope,
        cp_id,
        0,
        &gen_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(10_000);
    wal.create_room(
        RoomRow {
            scope: room_scope,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: Some(cp_id),
            prev_checkpoint_id: None,
            manifest_digest: manifest,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            policy_rev: 1,
            writer_fence: 0,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: false,
        },
        cp_rec,
    )
    .unwrap();
    let mut room = RoomActor::open(
        room_scope,
        Uuid::from_u128(0x9902),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps(),
    )
    .unwrap();

    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("fresh"))
        .unwrap();
    let peer = lease.peer();
    let j = SqliteJournal::open(
        dir.path().join("c2.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC202),
        caps(),
        lease,
        j,
    )
    .unwrap();

    let sess = AuthenticatedSession {
        session_id: Uuid::from_u128(0x5202),
        scope: room_scope,
        request_region: sc.region,
        actor_id: sc.account_id,
        role: DocumentRole::Editor,
        bound_peer: peer,
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0001)),
        tile_only: false,
        revoked: false,
    };
    let mut sock = CollabSocketSession::new(sess, 10_000);
    let hello = client.begin_connect(10_000, false).unwrap();
    let replies = sock.on_message(WsMessage::Binary(hello), 10_000, &mut room, &OsRandom);
    let mut fetch_req: Option<SnapshotPayload> = None;
    for msg in replies {
        if let WsMessage::Binary(b) = msg {
            for act in client.on_server_binary(&b, 10_010, false).unwrap() {
                if let ClientAction::FetchSnapshot(s) = act {
                    fetch_req = Some(s);
                }
            }
        }
    }
    let snap =
        fetch_req.expect("C2: fresh client MUST request genesis snapshot at LSN 0, not drop it");
    assert_eq!(snap.at_lsn, 0);
    client.install_verified_snapshot(&snap, gen_cp).unwrap();
    assert_eq!(client.save_status(), SaveStatus::Synced);
    assert_eq!(
        client.project_live().unwrap().canonical_digest(),
        expected_digest,
        "C2: fresh client must display published genesis content, not empty doc"
    );
}

#[test]
fn c3_crash_between_echo_commit_and_outbox_prune_reconciles_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("c3.sqlite");
    let sc = test_scope(303);
    let manifest = Digest([0xC3; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("tab1"))
        .unwrap();
    let peer = lease.peer();

    let j1 = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let mut c1 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC301),
        caps(),
        lease,
        j1,
    )
    .unwrap();
    let b1 = c1
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("echoed"),
                value: Some(String::from("yes")),
            },
        )
        .unwrap();
    // Simulate ACK received + durable remote echo committed, THEN crash BEFORE `prune_outbox_entry`!
    c1.journal_mut()
        .update_outbox_state(sc, b1.op_id, OutboxState::Acked { lsn: 1 })
        .unwrap();
    c1.journal_mut()
        .append_committed_remote_atomic(
            sc,
            &CommittedRemoteRow {
                lsn: 1,
                epoch: 1,
                op_id: b1.op_id,
                raw: b1.raw.clone(),
            },
        )
        .unwrap();
    let ctr = c1.peer_counter();
    drop(c1);

    // Reopen fresh SyncClient on same SQLite DB -> covered outbox entry MUST be reconciled & pruned!
    let mut reg2 = PeerRegistry::new();
    let lease2 = reg2
        .claim_existing(sc.doc_id, peer, ctr, String::from("tab2"))
        .unwrap();
    let j2 = SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
    let c2 = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC302),
        caps(),
        lease2,
        j2,
    )
    .unwrap();
    assert!(
        c2.outbox().is_empty(),
        "C3: startup must reconcile and prune outbox entries already covered by committed mirror"
    );
    assert_eq!(c2.committed_lsn(), 1);
    assert_eq!(c2.journal().load_doc(sc).unwrap().unwrap().outbox.len(), 0);
}

#[test]
fn c4_fallback_server_advertises_fallback_floor_so_reconnecting_client_applies_tail() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(304);
    let manifest = Digest([0xC4; 32]);
    let room_scope = RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x9004)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x9104)),
        doc_id: sc.doc_id,
        region: sc.region,
    };
    let key = RoomCipherKey::new(sc.region, KeyId(Uuid::from_u128(0xD204)), [0x24; 32]);
    let mut gen_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();
    let blobs = InMemoryCheckpointBlobStore::new();
    let cp0_id = Uuid::from_u128(0x8400);
    let cp0_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        room_scope,
        cp0_id,
        0,
        &gen_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(10_000);
    wal.create_room(
        RoomRow {
            scope: room_scope,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: Some(cp0_id),
            prev_checkpoint_id: None,
            manifest_digest: manifest,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            policy_rev: 1,
            writer_fence: 0,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: false,
        },
        cp0_rec,
    )
    .unwrap();
    let mut room = RoomActor::open(
        room_scope,
        Uuid::from_u128(0x9904),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps(),
    )
    .unwrap();

    // Commit LSN 1, 2 -> compact full at LSN 2 (cp2) -> commit LSN 3 -> compact full at LSN 3 (cp3).
    let ed = AuthenticatedSession {
        session_id: Uuid::from_u128(0x5401),
        scope: room_scope,
        request_region: sc.region,
        actor_id: sc.account_id,
        role: DocumentRole::Editor,
        bound_peer: PeerId(41),
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0001)),
        tile_only: false,
        revoked: false,
    };
    let _ = room.handle_hello(
        ed.clone(),
        0,
        &maktab_protocol::collab::HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: ed.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut ed_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest,
        },
        caps(),
    )
    .unwrap();
    let prod_cfg = CompactionConfig {
        batch_threshold: 1,
        tail_bytes_threshold: 1,
        prune_covered_hot_rows: true,
    };
    for idx in 1u64..=2 {
        let b = ed_eng
            .transact(
                editor_origin(sc, ed.bound_peer),
                Intent::SetMetadata {
                    key: format!("k{idx}"),
                    value: Some(format!("v{idx}")),
                },
            )
            .unwrap();
        let o = OfferMetadata::from_parts(
            b.op_id,
            b.peer,
            b.base.clone(),
            serde_json::to_vec(&b.intent).unwrap(),
            b.raw.len(),
            Digest(maktab_crypto::sha256(&b.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(idx);
        let _ = room.handle_client_offer(ed.session_id, &o, &b.raw, idx, &OsRandom);
    }
    let cp2 = room.compact_full(&OsRandom, prod_cfg).unwrap();
    let b3 = ed_eng
        .transact(
            editor_origin(sc, ed.bound_peer),
            Intent::SetMetadata {
                key: String::from("k3"),
                value: Some(String::from("v3_after_cp2")),
            },
        )
        .unwrap();
    let o3 = OfferMetadata::from_parts(
        b3.op_id,
        b3.peer,
        b3.base.clone(),
        serde_json::to_vec(&b3.intent).unwrap(),
        b3.raw.len(),
        Digest(maktab_crypto::sha256(&b3.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(3);
    let _ = room.handle_client_offer(ed.session_id, &o3, &b3.raw, 3, &OsRandom);
    let cp3 = room.compact_full(&OsRandom, prod_cfg).unwrap();

    // Corrupt cp3 blob -> reopen server via fallback to cp2 + WAL row 3!
    blobs.corrupt_blob(&cp3.checkpoint.blob_handle);
    wal.advance_clock_ms(20_000);
    let mut recovered = RoomActor::open(
        room_scope,
        Uuid::from_u128(0x9905),
        wal,
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps(),
    )
    .unwrap();
    assert!(recovered.recovered_from_fallback());
    let server_digest = recovered.project().unwrap().canonical_digest();

    // Now connect a REAL fresh SyncClient through encoded socket frames!
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("c4"))
        .unwrap();
    let peer = lease.peer();
    let j = SqliteJournal::open(
        dir.path().join("c4.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC401),
        caps(),
        lease,
        j,
    )
    .unwrap();
    let c_sess = AuthenticatedSession {
        session_id: Uuid::from_u128(0x5402),
        scope: room_scope,
        request_region: sc.region,
        actor_id: sc.account_id,
        role: DocumentRole::Editor,
        bound_peer: peer,
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0001)),
        tile_only: false,
        revoked: false,
    };
    let mut sock = CollabSocketSession::new(c_sess, 30_000);
    let hello = client.begin_connect(30_000, false).unwrap();
    let replies = sock.on_message(WsMessage::Binary(hello), 30_000, &mut recovered, &OsRandom);
    let mut snap_req = None;
    for msg in replies {
        if let WsMessage::Binary(b) = msg {
            for act in client.on_server_binary(&b, 30_010, false).unwrap() {
                if let ClientAction::FetchSnapshot(s) = act {
                    snap_req = Some(s);
                }
            }
        }
    }
    let snap = snap_req.expect("C4: client receives fallback snapshot at LSN 2");
    assert_eq!(snap.at_lsn, 2);
    // Load the actual verified cp2 blob and install it on client -> buffered tail row 3 MUST apply!
    let dl = maktab_server::collab::load_and_verify_checkpoint(
        &blobs,
        &key,
        room_scope,
        &cp2.checkpoint,
        Codec::LoroV1,
        manifest,
        caps(),
    )
    .unwrap();
    client.install_verified_snapshot(&snap, dl).unwrap();
    assert_eq!(
        client.committed_lsn(),
        3,
        "C4: client MUST apply WAL row 3 after installing fallback checkpoint at LSN 2"
    );
    assert_eq!(
        client.project_live().unwrap().canonical_digest(),
        server_digest
    );
}

#[test]
fn c5_discovery_with_unsent_old_epoch_edits_must_trigger_epoch_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(305);
    let manifest = Digest([0xC5; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("c5"))
        .unwrap();
    let peer = lease.peer();
    let j = SqliteJournal::open(
        dir.path().join("c5.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xC501),
        caps(),
        lease,
        j,
    )
    .unwrap();
    client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::SetMetadata {
                key: String::from("unsent_e1"),
                value: Some(String::from("must_recover")),
            },
        )
        .unwrap();

    // Even if caller passes `discovery_zero_epoch = true`, a journal that already has local
    // epoch-1 edits MUST NOT silently jump to epoch 2 without epoch recovery!
    let hello = client.begin_connect(10_000, true).unwrap();
    let hello_hdr = decode_frame(&hello, Some(sc.doc_id)).unwrap().header;
    // If WELCOME arrives on epoch 2 (e.g., if wire epoch was 0), client MUST trigger EpochResetRequired
    // instead of silently advancing epoch and stranding epoch-1 outbox!
    let welcome_e2 = encode_frame(
        sc.doc_id,
        2,
        1,
        &FrameBody::Welcome(WelcomePayload {
            session: Uuid::from_u128(0x5505),
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            head_lsn: 10,
            floor_lsn: 10,
            vector: Vec::new(),
            generation: 1,
            limits: WireLimits::default(),
            heartbeat_ms: 10_000,
        }),
    )
    .unwrap();
    let actions = client.on_server_binary(&welcome_e2, 10_010, false).unwrap();
    assert!(
        hello_hdr.epoch == 1
            || actions
                .iter()
                .any(|a| matches!(a, ClientAction::EpochResetRequired(_))),
        "C5: discovery with unsent epoch-1 edits must either send epoch=1 or force EpochResetRequired on epoch-2 WELCOME (got hdr.epoch={}, actions={actions:?})",
        hello_hdr.epoch
    );
    // And even if a server DOES send an epoch-2 WELCOME directly, client MUST NOT silently set epoch=2!
    assert_eq!(
        client.epoch(),
        1,
        "C5: client must never silently advance epoch past unsent local edits without recovery"
    );
    assert!(actions
        .iter()
        .any(|a| matches!(a, ClientAction::EpochResetRequired(_))));
}

#[test]
fn c11_paged_replay_beyond_64_updates_requests_continuation_until_live() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(311);
    let manifest = Digest([0xCB; 32]);
    let room_scope = RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x9011)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x9111)),
        doc_id: sc.doc_id,
        region: sc.region,
    };
    let key = RoomCipherKey::new(sc.region, KeyId(Uuid::from_u128(0xD211)), [0x2B; 32]);
    let mut gen_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();
    let blobs = InMemoryCheckpointBlobStore::new();
    let cp_id = Uuid::from_u128(0x8B00);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        room_scope,
        cp_id,
        0,
        &gen_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(10_000);
    wal.create_room(
        RoomRow {
            scope: room_scope,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: Some(cp_id),
            prev_checkpoint_id: None,
            manifest_digest: manifest,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            policy_rev: 1,
            writer_fence: 0,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: false,
        },
        cp_rec,
    )
    .unwrap();
    let mut room = RoomActor::open(
        room_scope,
        Uuid::from_u128(0x9911),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps(),
    )
    .unwrap();

    // Commit 65 small updates (> DEFAULT_REPLAY_PAGE_LIMIT = 64) on a quiet room!
    let ed = AuthenticatedSession {
        session_id: Uuid::from_u128(0x5B01),
        scope: room_scope,
        request_region: sc.region,
        actor_id: sc.account_id,
        role: DocumentRole::Editor,
        bound_peer: PeerId(61),
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0001)),
        tile_only: false,
        revoked: false,
    };
    let _ = room.handle_hello(
        ed.clone(),
        0,
        &maktab_protocol::collab::HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: ed.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut ed_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest,
        },
        caps(),
    )
    .unwrap();
    for i in 1u64..=65 {
        let b = ed_eng
            .transact(
                editor_origin(sc, ed.bound_peer),
                Intent::SetMetadata {
                    key: format!("k{i}"),
                    value: Some(format!("v{i}")),
                },
            )
            .unwrap();
        let o = OfferMetadata::from_parts(
            b.op_id,
            b.peer,
            b.base.clone(),
            serde_json::to_vec(&b.intent).unwrap(),
            b.raw.len(),
            Digest(maktab_crypto::sha256(&b.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(i);
        let _ = room.handle_client_offer(ed.session_id, &o, &b.raw, i, &OsRandom);
    }

    // Fresh client connects to the quiet room -> MUST request continuation page(s) and reach Live at LSN 65!
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("c11"))
        .unwrap();
    let peer = lease.peer();
    let j = SqliteJournal::open(
        dir.path().join("c11.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xCB01),
        caps(),
        lease,
        j,
    )
    .unwrap();
    let c_sess = AuthenticatedSession {
        session_id: Uuid::from_u128(0x5B02),
        scope: room_scope,
        request_region: sc.region,
        actor_id: sc.account_id,
        role: DocumentRole::Editor,
        bound_peer: peer,
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0001)),
        tile_only: false,
        revoked: false,
    };
    let mut sock = CollabSocketSession::new(c_sess, 10_000);
    let mut outbound = vec![client.begin_connect(10_000, false).unwrap()];
    for round in 0..8 {
        if outbound.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for frame in outbound {
            let replies = sock.on_message(
                WsMessage::Binary(frame),
                10_000 + round * 10,
                &mut room,
                &OsRandom,
            );
            for m in replies {
                if let WsMessage::Binary(b) = m {
                    for act in client
                        .on_server_binary(&b, 10_005 + round * 10, false)
                        .unwrap()
                    {
                        if let ClientAction::SendBinary(f) = act {
                            next.push(f);
                        }
                    }
                }
            }
        }
        outbound = next;
    }
    assert_eq!(
        client.committed_lsn(),
        65,
        "C11: client must paginate past 64 updates and reach LSN 65"
    );
    assert_eq!(client.state(), SyncState::Live);
    assert_eq!(client.save_status(), SaveStatus::Synced);
}

#[test]
fn c12_pending_crdt_import_does_not_advance_committed_lsn_or_prune_outbox() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(312);
    let manifest = Digest([0xCC; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("c12"))
        .unwrap();
    let j = SqliteJournal::open(
        dir.path().join("c12.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xCC01),
        caps(),
        lease,
        j,
    )
    .unwrap();

    // Build two dependent Loro updates from remote peer 77: B1 then B2 (depends on B1).
    let mut remote = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(77),
            manifest,
        },
        caps(),
    )
    .unwrap();
    let r_origin = editor_origin(sc, PeerId(77));
    let _b1 = remote
        .transact(
            r_origin,
            Intent::SetMetadata {
                key: String::from("m1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let b2 = remote
        .transact(
            r_origin,
            Intent::SetMetadata {
                key: String::from("m2"),
                value: Some(String::from("v2")),
            },
        )
        .unwrap();

    // Deliver B2 WITHOUT B1 as LSN 1 -> Loro returns `Ok(Applied { pending: true, .. })`!
    let mut offer = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap();
    offer.lsn = Some(1);
    offer.actor = Some(sc.account_id);
    let f_o = encode_frame(sc.doc_id, 1, 1, &FrameBody::Offer(offer)).unwrap();
    let f_u = encode_frame(sc.doc_id, 1, 2, &FrameBody::Update(b2.raw)).unwrap();
    let _ = client.on_server_binary(&f_o, 1_000, false).unwrap();
    let acts = client.on_server_binary(&f_u, 1_001, false).unwrap();

    assert_eq!(
        client.committed_lsn(),
        0,
        "C12: pending CRDT import must NOT advance committed_lsn"
    );
    assert!(
        acts.iter()
            .any(|a| matches!(a, ClientAction::SendBinary(b) if matches!(
                decode_frame(b, Some(sc.doc_id)).map(|f| f.body),
                Ok(FrameBody::Need(_))
            ))),
        "C12: pending CRDT import must request NEED resync"
    );
}

#[test]
fn c16_partial_recovery_reapply_retry_is_idempotent_without_duplicating_edits() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(316);
    let manifest = Digest([0xCF; 32]);
    let mut reg = PeerRegistry::new();
    let lease = reg
        .allocate_exclusive(sc.doc_id, String::from("c16"))
        .unwrap();
    let peer = lease.peer();
    let j = SqliteJournal::open(
        dir.path().join("c16.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    let mut client = SyncClient::open(
        sc,
        Codec::LoroV1,
        COLLAB_SCHEMA_VERSION,
        1,
        manifest,
        1,
        1,
        Uuid::from_u128(0xCF01),
        caps(),
        lease,
        j,
    )
    .unwrap();
    let node_id = EntityId(Uuid::from_u128(0xE316));
    client
        .apply_local_edit(
            editor_origin(sc, peer),
            Intent::CreateNode {
                id: node_id,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();

    // Two selected recovery intents: first inserts "A", second inserts a huge string that hits quota!
    let intents = vec![
        Intent::TextInsert {
            target: node_id,
            pos: 0,
            text: String::from("A"),
        },
        Intent::SetMetadata {
            key: String::from("huge"),
            value: Some("Z".repeat(4096)),
        },
    ];
    let branch_id = Uuid::from_u128(0xC16B_0001);
    let indexed: Vec<(u32, Intent)> = intents
        .into_iter()
        .enumerate()
        .map(|(i, intent)| (i as u32, intent))
        .collect();
    // Set quota large enough for the first intent ("A"), too small for the second 4 KiB intent.
    client.journal_mut().set_quota_bytes(Some(3_000));
    let first_attempt =
        client.reapply_recovered_branch_selection(branch_id, DocumentRole::Editor, indexed.clone());
    assert!(
        first_attempt.is_err(),
        "C16: second intent must fail on quota exhaustion"
    );

    // Clear quota exhaustion and retry the exact same selection -> "A" MUST appear ONCE, never "AA"!
    client.journal_mut().set_quota_bytes(None);
    client.clear_quota_exhaustion();
    client
        .reapply_recovered_branch_selection(branch_id, DocumentRole::Editor, indexed)
        .expect("C16: retry after quota recovery succeeds");

    let doc = client.project_live().unwrap();
    let text: String = doc
        .texts
        .get(&node_id)
        .map(|runs| runs.iter().map(|r| r.text.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(
        text, "A",
        "C16: retrying a partially failed recovery reapply must NOT duplicate the first edit"
    );
}

#[test]
fn a1_client_session_expired_keeps_unsent_edits_and_prompts_signin() {
    for (seed, codec) in [(190u128, Codec::LoroV1), (191u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc = test_scope(seed);
        let manifest = Digest([0x44; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg
            .allocate_exclusive(sc.doc_id, format!("a1-sess-{seed}"))
            .unwrap();
        let peer = lease.peer();
        let j = SqliteJournal::open(
            dir.path().join("a1.sqlite"),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xA100 + seed),
            caps(),
            lease,
            j,
        )
        .unwrap();

        // Create an unsent local edit.
        client
            .apply_local_edit(
                editor_origin(sc, peer),
                Intent::SetMetadata {
                    key: String::from("unsent"),
                    value: Some(String::from("must_stay_safe")),
                },
            )
            .unwrap();
        assert_eq!(client.outbox().len(), 1);

        // Server sends retryable ERROR(SessionExpired) (idle timeout, NOT Revoked!).
        let err_frame = encode_frame(
            sc.doc_id,
            1,
            99,
            &FrameBody::Error(ErrorPayload {
                code: WireErrorCode::SessionExpired,
                op_id: None,
                retryable: true,
                policy_rev: Some(1),
            }),
        )
        .unwrap();
        let acts = client.on_server_binary(&err_frame, 2_000, false).unwrap();
        assert!(
            acts.iter()
                .any(|a| matches!(a, ClientAction::CloseSocket { retryable: true })),
            "A1 ({codec:?}): SessionExpired must close socket as retryable"
        );
        assert_eq!(
            client.save_status(),
            SaveStatus::SessionExpired,
            "A1 ({codec:?}): must prompt user to sign in again, NOT show Revoked or Synced"
        );
        assert_eq!(
            client.save_status().label(),
            SyncStatusLabel::SessionExpired,
            "A1 ({codec:?}): SyncStatusLabel must be SessionExpired"
        );
        assert!(!SyncStatusLabel::SessionExpired.text(Locale::En).is_empty());
        assert!(!SyncStatusLabel::SessionExpired.text(Locale::Ar).is_empty());
        assert_eq!(
            client.outbox().len(),
            1,
            "A1 ({codec:?}): SessionExpired MUST keep all unsent edits intact in local journal!"
        );
        assert_eq!(
            client
                .project_live()
                .unwrap()
                .metadata
                .get("unsent")
                .map(String::as_str),
            Some("must_stay_safe")
        );
    }
}

#[test]
fn b1_unsent_deletions_survive_restart_and_duplicate_conflict_preserves_edit_both_engines() {
    for (seed, codec) in [(192u128, Codec::LoroV1), (193u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("b1.sqlite");
        let sc = test_scope(seed);
        let manifest = Digest([0x44; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg
            .allocate_exclusive(sc.doc_id, format!("b1-init-{seed}"))
            .unwrap();
        let peer = lease.peer();
        let p1 = EntityId(Uuid::from_u128(0xEB11 + seed));
        let p2 = EntityId(Uuid::from_u128(0xEB22 + seed));

        // Build committed genesis checkpoint containing text, bold mark, metadata, and second block.
        let mut gen_eng = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest,
            },
            caps(),
        )
        .unwrap();
        gen_eng
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer: PeerId(1),
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: p1,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                    Intent::TextInsert {
                        target: p1,
                        pos: 0,
                        text: String::from("HelloWorld"),
                    },
                    Intent::TextMark {
                        target: p1,
                        start: 0,
                        end: 5,
                        key: String::from("bold"),
                        value: String::from("true"),
                    },
                    Intent::SetMetadata {
                        key: String::from("k"),
                        value: Some(String::from("v")),
                    },
                    Intent::CreateNode {
                        id: p2,
                        parent: None,
                        index: Some(1),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                ]),
            )
            .unwrap();
        let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();

        let open_client = |peer_lease, tab_seed: u128| {
            let j =
                SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
            SyncClient::open(
                sc,
                codec,
                COLLAB_SCHEMA_VERSION,
                1,
                manifest,
                1,
                1,
                Uuid::from_u128(tab_seed),
                caps(),
                peer_lease,
                j,
            )
            .unwrap()
        };

        // Install committed genesis at LSN 0, then apply 4 offline deletions with a FULL RESTART
        // before sending after EACH ONE!
        {
            let mut c = open_client(lease, 0xB101);
            let snap = SnapshotPayload {
                checkpoint_id: Uuid::from_u128(0x9B10 + seed),
                at_lsn: 0,
                stamp: gen_cp.at.clone(),
                manifest,
                size: gen_cp.snapshot.len() as u64,
                digest: Digest(maktab_crypto::sha256(&gen_cp.snapshot)),
                pending_digest: None,
            };
            c.install_verified_snapshot(&snap, gen_cp).unwrap();
            c.apply_local_edit(
                editor_origin(sc, peer),
                Intent::TextDelete {
                    target: p1,
                    pos: 5,
                    len: 5,
                },
            )
            .unwrap();
        }
        // Restart 1: unsent TextDelete MUST survive restart!
        {
            let mut reg2 = PeerRegistry::new();
            let lease2 = reg2.claim_existing(sc.doc_id, peer, 1, "r1").unwrap();
            let mut c = open_client(lease2, 0xB102);
            assert_eq!(
                c.outbox().len(),
                1,
                "B1 ({codec:?}): unsent TextDelete MUST NOT be pruned on restart!"
            );
            assert_eq!(
                c.project_live().unwrap().plain_text(p1).as_deref(),
                Some("Hello")
            );
            c.apply_local_edit(
                editor_origin(sc, peer),
                Intent::TextUnmark {
                    target: p1,
                    start: 0,
                    end: 5,
                    key: String::from("bold"),
                },
            )
            .unwrap();
        }
        // Restart 2: unsent TextUnmark MUST survive restart!
        {
            let mut reg3 = PeerRegistry::new();
            let lease3 = reg3.claim_existing(sc.doc_id, peer, 2, "r2").unwrap();
            let mut c = open_client(lease3, 0xB103);
            assert_eq!(
                c.outbox().len(),
                2,
                "B1 ({codec:?}): unsent TextUnmark MUST NOT be pruned on restart!"
            );
            c.apply_local_edit(
                editor_origin(sc, peer),
                Intent::SetMetadata {
                    key: String::from("k"),
                    value: None,
                },
            )
            .unwrap();
        }
        // Restart 3: unsent metadata removal MUST survive restart!
        {
            let mut reg4 = PeerRegistry::new();
            let lease4 = reg4.claim_existing(sc.doc_id, peer, 3, "r3").unwrap();
            let mut c = open_client(lease4, 0xB104);
            assert_eq!(
                c.outbox().len(),
                3,
                "B1 ({codec:?}): unsent metadata removal MUST NOT be pruned on restart!"
            );
            assert!(!c.project_live().unwrap().metadata.contains_key("k"));
            c.apply_local_edit(editor_origin(sc, peer), Intent::DeleteNode { id: p2 })
                .unwrap();
        }
        // Restart 4: unsent block DeleteNode MUST survive restart AND DuplicateConflict MUST
        // preserve (isolate) the user's edit rather than dropping or ignoring it!
        {
            let mut reg5 = PeerRegistry::new();
            let lease5 = reg5.claim_existing(sc.doc_id, peer, 4, "r4").unwrap();
            let mut c = open_client(lease5, 0xB105);
            assert_eq!(
                c.outbox().len(),
                4,
                "B1 ({codec:?}): unsent block DeleteNode MUST NOT be pruned on restart!"
            );
            assert!(!c.project_live().unwrap().nodes.contains_key(&p2));

            let op_id = c.outbox()[0].op_id;
            let dup_err = encode_frame(
                sc.doc_id,
                1,
                50,
                &FrameBody::Error(ErrorPayload {
                    code: WireErrorCode::DuplicateConflict,
                    op_id: Some(op_id),
                    retryable: false,
                    policy_rev: Some(1),
                }),
            )
            .unwrap();
            c.on_server_binary(&dup_err, 5_000, false).unwrap();
            assert_eq!(
                c.outbox().len(),
                4,
                "B1 ({codec:?}): DuplicateConflict must NEVER drop the user's outbox entries"
            );
            assert!(
                c.isolated_op_ids().contains(&op_id),
                "B1 ({codec:?}): DuplicateConflict must isolate the entry (never silently fall through)"
            );
            assert_eq!(
                c.save_status(),
                SaveStatus::EditRejected,
                "B1 ({codec:?}): isolated DuplicateConflict must surface EditRejected, never Synced"
            );
        }
    }
}

#[test]
fn b10_import_committed_checked_rejects_pending_import_and_preserves_outbox_both_engines() {
    for (seed, codec) in [(194u128, Codec::LoroV1), (195u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc = test_scope(seed);
        let manifest = Digest([0x44; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg
            .allocate_exclusive(sc.doc_id, format!("b10-{seed}"))
            .unwrap();
        let peer = lease.peer();
        let j = SqliteJournal::open(
            dir.path().join("b10.sqlite"),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB100 + seed),
            caps(),
            lease,
            j,
        )
        .unwrap();

        // Keep one unsent local edit in outbox.
        client
            .apply_local_edit(
                editor_origin(sc, peer),
                Intent::SetMetadata {
                    key: String::from("local_keep"),
                    value: Some(String::from("yes")),
                },
            )
            .unwrap();
        assert_eq!(client.outbox().len(), 1);

        // Remote writer creates b1 (paragraph + text) and b2 (edit depending on b1).
        let mut remote = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(77),
                manifest,
            },
            caps(),
        )
        .unwrap();
        let node = EntityId(Uuid::from_u128(0xEB10_0000 + seed));
        let r_origin = LocalOrigin {
            doc_id: sc.doc_id,
            account_id: sc.account_id,
            peer: PeerId(77),
            action_group: Uuid::from_u128(1),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        let _b1 = remote
            .transact(
                r_origin,
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: node,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                    Intent::TextInsert {
                        target: node,
                        pos: 0,
                        text: String::from("hello"),
                    },
                ]),
            )
            .unwrap();
        let b2 = remote
            .transact(
                r_origin,
                Intent::TextInsert {
                    target: node,
                    pos: 5,
                    text: String::from(" world"),
                },
            )
            .unwrap();

        // Delivering b2 WITHOUT b1 produces `Applied { pending: true }` -> MUST fail, MUST NOT
        // advance committed_lsn, and MUST preserve local outbox!
        let err = client.import_committed_checked(1, 1, b2.op_id, &b2.raw);
        assert!(
            err.is_err(),
            "B10 ({codec:?}): import_committed_checked MUST reject pending CRDT import!"
        );
        assert_eq!(
            client.committed_lsn(),
            0,
            "B10 ({codec:?}): committed_lsn MUST NOT advance on pending import"
        );
        assert_eq!(
            client.outbox().len(),
            1,
            "B10 ({codec:?}): outbox MUST be preserved on rejected pending import"
        );
    }
}

#[test]
fn a2_b8_b9_typed_undo_redo_survives_interleaved_edits_split_ranges_reconnect_compaction_all_types_both_engines(
) {
    for (seed, codec) in [(196u128, Codec::LoroV1), (197u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc_a = test_scope(seed);
        let sc_b = JournalScope {
            account_id: ActorId(Uuid::from_u128(0xB900 + seed)),
            ..sc_a
        };
        let manifest = Digest([0x99; 32]);
        let room_scope = RoomScope {
            tenant_id: TenantId(Uuid::from_u128(0x1900 + seed)),
            workspace_id: WorkspaceId(Uuid::from_u128(0x2900 + seed)),
            doc_id: sc_a.doc_id,
            region: sc_a.region,
        };
        let key = RoomCipherKey::new(sc_a.region, KeyId(Uuid::from_u128(0xD901)), [0x5Au8; 32]);
        let mut gen_eng = open_engine(
            EngineConfig {
                doc_id: sc_a.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest,
            },
            caps(),
        )
        .unwrap();
        let p_main = EntityId(Uuid::from_u128(0xEB91 + seed));
        let list_id = EntityId(Uuid::from_u128(0xEB92 + seed));
        let p_extra = EntityId(Uuid::from_u128(0xEB93 + seed));
        let item1 = EntityId(Uuid::from_u128(0xEB94 + seed));
        gen_eng
            .transact(
                LocalOrigin {
                    doc_id: sc_a.doc_id,
                    account_id: sc_a.account_id,
                    peer: PeerId(1),
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::CreateNode {
                    id: p_main,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let gen_cp = gen_eng.checkpoint(Cut::Full).unwrap();
        let blobs = InMemoryCheckpointBlobStore::new();
        let cp_id = Uuid::from_u128(0x9990 + seed);
        let cp_rec = upload_and_verify_checkpoint(
            &blobs,
            &key,
            &OsRandom,
            room_scope,
            cp_id,
            0,
            &gen_cp,
            BTreeMap::new(),
            CheckpointCutKind::Full,
        )
        .unwrap();
        let wal = InMemoryRoomWalStore::new(10_000);
        wal.create_room(
            RoomRow {
                scope: room_scope,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_id),
                prev_checkpoint_id: None,
                manifest_digest: manifest,
                acl_generation: 1,
                restore_generation: Uuid::nil(),
                policy_rev: 1,
                writer_fence: 0,
                lease_owner: None,
                lease_until_ms: None,
                restore_fenced: false,
                is_vault: false,
                trashed: false,
            },
            cp_rec,
        )
        .unwrap();
        let mut room = RoomActor::open(
            room_scope,
            Uuid::from_u128(0xAA90 + seed),
            wal.clone(),
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key.clone(),
            caps(),
        )
        .unwrap();

        let mut reg = PeerRegistry::new();
        let lease_a = reg
            .allocate_exclusive(sc_a.doc_id, format!("a-{seed}"))
            .unwrap();
        let lease_b = reg
            .allocate_exclusive(sc_b.doc_id, format!("b-{seed}"))
            .unwrap();
        let peer_a = lease_a.peer();
        let peer_b = lease_b.peer();
        let ja = SqliteJournal::open(
            dir.path().join("a.sqlite"),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let jb = SqliteJournal::open(
            dir.path().join("b.sqlite"),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let mut client_a = SyncClient::open(
            sc_a,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xA901 + seed),
            caps(),
            lease_a,
            ja,
        )
        .unwrap();
        let mut client_b = SyncClient::open(
            sc_b,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB901 + seed),
            caps(),
            lease_b,
            jb,
        )
        .unwrap();

        let mk_sess = |id: u128, actor: ActorId, peer: PeerId| AuthenticatedSession {
            session_id: Uuid::from_u128(0x5900 + id),
            scope: room_scope,
            request_region: sc_a.region,
            actor_id: actor,
            role: DocumentRole::Editor,
            bound_peer: peer,
            acl_generation: 1,
            restore_generation: Uuid::nil(),
            expires_at_ms: None,
            auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E59_0000 + id)),
            tile_only: false,
            revoked: false,
        };
        let mut sock_a = CollabSocketSession::new(mk_sess(1, sc_a.account_id, peer_a), 10_000);
        let mut sock_b = CollabSocketSession::new(mk_sess(2, sc_b.account_id, peer_b), 10_000);

        let pump = |client: &mut SyncClient<SqliteJournal>,
                    sock: &mut CollabSocketSession,
                    room: &mut RoomActor<
            InMemoryRoomWalStore,
            InMemoryCheckpointBlobStore,
            TestRoomPolicyGuard,
        >,
                    blobs: &InMemoryCheckpointBlobStore,
                    key: &RoomCipherKey,
                    initial: Vec<Vec<u8>>,
                    t: u64| {
            let mut outbound = initial;
            for step in 0..8u64 {
                let mut replies = Vec::new();
                for f in outbound.drain(..) {
                    replies.extend(sock.on_message(
                        WsMessage::Binary(f),
                        t + step * 5,
                        room,
                        &OsRandom,
                    ));
                }
                replies.extend(sock.flush_room_queue(room));
                if replies.is_empty() {
                    break;
                }
                for msg in replies {
                    if let WsMessage::Binary(b) = msg {
                        if let Ok(fr) = decode_frame(&b, Some(sc_a.doc_id)) {
                            if let FrameBody::Error(ref e) = fr.body {
                                panic!("pump ({codec:?}) received unexpected wire error: {e:?}");
                            }
                            if let FrameBody::Need(ref n) = fr.body {
                                panic!("pump ({codec:?}) received unexpected wire need: {n:?}");
                            }
                        }
                        for act in client
                            .on_server_binary(&b, t + step * 5 + 1, false)
                            .unwrap()
                        {
                            match act {
                                ClientAction::SendBinary(nb) => outbound.push(nb),
                                ClientAction::FetchSnapshot(sp) => {
                                    let rec = room
                                        .wal()
                                        .load_checkpoint(room_scope, sp.checkpoint_id)
                                        .unwrap()
                                        .unwrap();
                                    let dl = maktab_server::collab::load_and_verify_checkpoint(
                                        blobs,
                                        key,
                                        room_scope,
                                        &rec,
                                        codec,
                                        manifest,
                                        caps(),
                                    )
                                    .unwrap();
                                    client.install_verified_snapshot(&sp, dl).unwrap();
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        };

        // Connect both clients and sync genesis snapshot.
        let ha = client_a.begin_connect(10_000, false).unwrap();
        pump(
            &mut client_a,
            &mut sock_a,
            &mut room,
            &blobs,
            &key,
            vec![ha],
            10_000,
        );
        let hb = client_b.begin_connect(10_010, false).unwrap();
        pump(
            &mut client_b,
            &mut sock_b,
            &mut room,
            &blobs,
            &key,
            vec![hb],
            10_010,
        );

        let origin_a = |grp: u128, src: ActionSource| LocalOrigin {
            doc_id: sc_a.doc_id,
            account_id: sc_a.account_id,
            peer: peer_a,
            action_group: Uuid::from_u128(grp),
            source: src,
            role: DocumentRole::Editor,
        };
        let origin_b = |grp: u128| LocalOrigin {
            doc_id: sc_b.doc_id,
            account_id: sc_b.account_id,
            peer: peer_b,
            action_group: Uuid::from_u128(grp),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };

        // 1. Alice writes "hello world" (group 1), adds bold mark + list item + tree node (group 2).
        client_a
            .apply_local_edit(
                origin_a(1, ActionSource::UserEdit),
                Intent::TextInsert {
                    target: p_main,
                    pos: 0,
                    text: String::from("hello world"),
                },
            )
            .unwrap();
        let fa1 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a,
            &mut room,
            &blobs,
            &key,
            fa1,
            10_100,
        );
        pump(
            &mut client_b,
            &mut sock_b,
            &mut room,
            &blobs,
            &key,
            vec![],
            10_110,
        );

        // 2. Bob inserts "BIG " right in the MIDDLE of Alice's text -> SPLIT RANGE ("hello BIG world")!
        client_b
            .apply_local_edit(
                origin_b(2),
                Intent::TextInsert {
                    target: p_main,
                    pos: 6,
                    text: String::from("BIG "),
                },
            )
            .unwrap();
        let fb1 = client_b.flush_pending_offers().unwrap();
        pump(
            &mut client_b,
            &mut sock_b,
            &mut room,
            &blobs,
            &key,
            fb1,
            10_200,
        );
        pump(
            &mut client_a,
            &mut sock_a,
            &mut room,
            &blobs,
            &key,
            vec![],
            10_210,
        );
        assert_eq!(
            client_a
                .project_live()
                .unwrap()
                .plain_text(p_main)
                .as_deref(),
            Some("hello BIG world")
        );

        // 3. Alice adds mark + list item + extra tree node (group 3), then syncs.
        client_a
            .apply_local_edit(
                origin_a(3, ActionSource::UserEdit),
                Intent::Compound(vec![
                    Intent::TextMark {
                        target: p_main,
                        start: 0,
                        end: 5,
                        key: String::from("bold"),
                        value: String::from("true"),
                    },
                    Intent::ListInsert {
                        list_id,
                        index: 0,
                        item_id: item1,
                        value: String::from("alpha"),
                    },
                    Intent::CreateNode {
                        id: p_extra,
                        parent: None,
                        index: Some(1),
                        node_kind: String::from("heading"),
                        attrs: BTreeMap::from([(String::from("level"), String::from("2"))]),
                    },
                ]),
            )
            .unwrap();
        let fa2 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a,
            &mut room,
            &blobs,
            &key,
            fa2,
            10_300,
        );
        pump(
            &mut client_b,
            &mut sock_b,
            &mut room,
            &blobs,
            &key,
            vec![],
            10_310,
        );

        // 4. Alice DISCONNECTS; Bob adds "!" at end; server runs FULL COMPACTION with pruning!
        client_a.on_disconnect();
        let _ = sock_a.on_message(WsMessage::Close, 10_350, &mut room, &OsRandom);
        client_b
            .apply_local_edit(
                origin_b(4),
                Intent::TextInsert {
                    target: p_main,
                    pos: 15,
                    text: String::from("!"),
                },
            )
            .unwrap();
        let fb2 = client_b.flush_pending_offers().unwrap();
        pump(
            &mut client_b,
            &mut sock_b,
            &mut room,
            &blobs,
            &key,
            fb2,
            10_400,
        );
        room.compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: true,
            },
        )
        .unwrap();

        // 5. Alice RECONNECTS on a new socket -> downloads & installs the compacted snapshot!
        let mut sock_a2 = CollabSocketSession::new(mk_sess(3, sc_a.account_id, peer_a), 10_500);
        let ha2 = client_a.begin_connect(10_500, false).unwrap();
        pump(
            &mut client_a,
            &mut sock_a2,
            &mut room,
            &blobs,
            &key,
            vec![ha2],
            10_500,
        );
        assert_eq!(
            client_a
                .project_live()
                .unwrap()
                .plain_text(p_main)
                .as_deref(),
            Some("hello BIG world!"),
            "step5 ({codec:?}): room_head={} room_text={:?} client_a_lsn={} client_b_status={:?}",
            room.room().head_lsn,
            room.project().unwrap().plain_text(p_main),
            client_a.committed_lsn(),
            client_b.save_status()
        );

        // 6. Alice UNDOES group 3 (mark + list + tree node) AFTER remote edit, reconnect & compaction!
        let u1 = client_a
            .undo_local_edit(origin_a(10, ActionSource::Undo))
            .expect("B9: undo of group 3 MUST survive remote edits, reconnect, and compaction");
        assert!(
            !matches!(u1.intent, Intent::UndoStep { .. } | Intent::RedoStep { .. }),
            "A2/B8: undo must emit verified ordinary typed intents"
        );
        let fu1 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a2,
            &mut room,
            &blobs,
            &key,
            fu1,
            10_600,
        );
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        let doc_after_u1 = room.project().unwrap();
        assert!(!doc_after_u1.nodes.contains_key(&p_extra));
        assert!(doc_after_u1.lists.get(&list_id).is_none_or(Vec::is_empty));
        assert!(doc_after_u1
            .texts
            .get(&p_main)
            .unwrap()
            .iter()
            .all(|r| !r.marks.contains_key("bold")));

        // 7. Alice UNDOES group 1 ("hello world" split by Bob's "BIG "!) -> Bob's "BIG !" MUST survive!
        let _u2 = client_a
            .undo_local_edit(origin_a(11, ActionSource::Undo))
            .expect("B9: second undo (split range) MUST succeed after compaction");
        let fu2 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a2,
            &mut room,
            &blobs,
            &key,
            fu2,
            10_700,
        );
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        assert_eq!(
            room.project().unwrap().plain_text(p_main).as_deref(),
            Some("BIG !"),
            "A2/B8/B9 ({codec:?}): split-range undo must remove ONLY Alice's text and preserve Bob's 'BIG !'"
        );

        // 8. Alice REDOES group 1 AND group 3 -> BOTH restore cleanly while Bob's "BIG !" stays intact!
        let r1 = client_a
            .redo_local_edit(origin_a(12, ActionSource::Redo))
            .expect("B9: redo of split-range text MUST succeed");
        assert!(!matches!(
            r1.intent,
            Intent::UndoStep { .. } | Intent::RedoStep { .. }
        ));
        let fr1 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a2,
            &mut room,
            &blobs,
            &key,
            fr1,
            10_800,
        );
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        assert_eq!(
            room.project().unwrap().plain_text(p_main).as_deref(),
            Some("hello BIG world!"),
            "A2/B8/B9 ({codec:?}): redo must restore Alice's split-range text around Bob's edit"
        );

        let _r2 = client_a
            .redo_local_edit(origin_a(13, ActionSource::Redo))
            .expect("B9: redo of mark + list + tree node MUST succeed");
        let fr2 = client_a.flush_pending_offers().unwrap();
        pump(
            &mut client_a,
            &mut sock_a2,
            &mut room,
            &blobs,
            &key,
            fr2,
            10_900,
        );
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        let final_doc = room.project().unwrap();
        assert!(final_doc.nodes.contains_key(&p_extra));
        assert_eq!(final_doc.lists.get(&list_id).map(Vec::len), Some(1));
        assert!(final_doc.texts.get(&p_main).unwrap().iter().any(|r| r
            .marks
            .get("bold")
            .map(String::as_str)
            == Some("true")));
    }
}

#[test]
fn b2_recovery_reapply_crash_after_commit_is_idempotent_for_same_and_overlapping_selection_both_engines(
) {
    for (seed, codec) in [(420u128, Codec::LoroV1), (421u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join(format!("b2-{seed}.sqlite"));
        let sc = test_scope(seed);
        let manifest = Digest([0xB2; 32]);
        let mut reg = PeerRegistry::new();
        let lease1 = reg
            .allocate_exclusive(sc.doc_id, format!("b2-w1-{seed}"))
            .unwrap();
        let peer = lease1.peer();

        let j1 =
            SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let mut c1 = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB200 + seed),
            caps(),
            lease1,
            j1,
        )
        .unwrap();

        let p_node = EntityId(Uuid::from_u128(0xEB20 + seed));
        c1.apply_local_edit(
            editor_origin(sc, peer),
            Intent::CreateNode {
                id: p_node,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();

        let branch_id = Uuid::from_u128(0xB299_0000 + seed);
        let intents = [
            Intent::TextInsert {
                target: p_node,
                pos: 0,
                text: String::from("A"),
            },
            Intent::TextInsert {
                target: p_node,
                pos: 1,
                text: String::from("B"),
            },
            Intent::TextInsert {
                target: p_node,
                pos: 2,
                text: String::from("C"),
            },
        ];

        // 1. Commit selection [0, 1] ("A", "B") durably bound to `branch_id`, then simulate
        //    crash before caller learns the result (close + reopen fresh SqliteJournal & SyncClient).
        let ops_1 = c1
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(0, intents[0].clone()), (1, intents[1].clone())],
            )
            .expect("initial reapply of [0, 1]");
        assert_eq!(ops_1.len(), 2);
        let outbox_after_1 = c1.outbox().len();
        let ctr_after = c1.peer_counter();
        let _ = c1.close(&mut reg);

        // 2. Reopen fresh SqliteJournal + SyncClient: retry SAME selection [0, 1] -> MUST return
        //    exact stored op_ids with ZERO new outbox rows and text == "AB"!
        let lease2 = reg
            .claim_existing(sc.doc_id, peer, ctr_after, format!("b2-w2-{seed}"))
            .unwrap();
        let j2 =
            SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let mut c2 = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB210 + seed),
            caps(),
            lease2,
            j2,
        )
        .unwrap();
        let ops_same = c2
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(0, intents[0].clone()), (1, intents[1].clone())],
            )
            .expect("retry of same selection [0, 1]");
        assert_eq!(
            ops_same, ops_1,
            "B2 ({codec:?}): repeating same selection must return the exact stored op_ids"
        );
        assert_eq!(
            c2.outbox().len(),
            outbox_after_1,
            "B2 ({codec:?}): repeating same selection must add ZERO outbox rows"
        );
        assert_eq!(
            c2.project_live().unwrap().plain_text(p_node).as_deref(),
            Some("AB"),
            "B2 ({codec:?}): retrying same recovery selection after crash-after-commit MUST NOT duplicate edits!"
        );

        // 3. Apply OVERLAPPING selection [1, 2] -> index 1 reuses ops_1[1], ONLY index 2 commits!
        let ops_overlap = c2
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(1, intents[1].clone()), (2, intents[2].clone())],
            )
            .expect("overlapping selection [1, 2]");
        assert_eq!(ops_overlap.len(), 2);
        assert_eq!(
            ops_overlap[0], ops_1[1],
            "B2 ({codec:?}): overlapping index 1 must reuse stored op_id"
        );
        assert_ne!(ops_overlap[1], ops_1[0]);
        assert_ne!(ops_overlap[1], ops_1[1]);
        assert_eq!(
            c2.outbox().len(),
            outbox_after_1 + 1,
            "B2 ({codec:?}): overlapping selection [1, 2] must append ONLY index 2"
        );
        assert_eq!(
            c2.project_live().unwrap().plain_text(p_node).as_deref(),
            Some("ABC"),
            "B2 ({codec:?}): overlapping selection must leave exact text 'ABC'"
        );

        // 4. Mirror the exact crash + reopen + same + overlapping selection on IndexedDbOpfsJournal!
        let sc_web = test_scope(seed + 10);
        let shared_idb = SharedIdbStore::new();
        let shared_opfs = SharedOpfs::new(None);
        let mut reg_web = PeerRegistry::new();
        let wl1 = reg_web
            .allocate_exclusive(sc_web.doc_id, format!("b2-idb1-{seed}"))
            .unwrap();
        let wpeer = wl1.peer();
        let wj1 = IndexedDbOpfsJournal::open_shared(
            shared_opfs.clone(),
            shared_idb.clone(),
            test_cipher_key(),
            Arc::new(OsRandom),
        );
        let mut wc1 = SyncClient::open(
            sc_web,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB230 + seed),
            caps(),
            wl1,
            wj1,
        )
        .unwrap();
        wc1.apply_local_edit(
            editor_origin(sc_web, wpeer),
            Intent::CreateNode {
                id: p_node,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
        let w_ops1 = wc1
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(0, intents[0].clone()), (1, intents[1].clone())],
            )
            .unwrap();
        let w_ctr = wc1.peer_counter();
        let _ = wc1.close(&mut reg_web);

        let wl2 = reg_web
            .claim_existing(sc_web.doc_id, wpeer, w_ctr, format!("b2-idb2-{seed}"))
            .unwrap();
        let wj2 = IndexedDbOpfsJournal::open_shared(
            shared_opfs,
            shared_idb,
            test_cipher_key(),
            Arc::new(OsRandom),
        );
        let mut wc2 = SyncClient::open(
            sc_web,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xB240 + seed),
            caps(),
            wl2,
            wj2,
        )
        .unwrap();
        assert_eq!(
            wc2.reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(0, intents[0].clone()), (1, intents[1].clone())],
            )
            .unwrap(),
            w_ops1
        );
        let w_overlap = wc2
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(1, intents[1].clone()), (2, intents[2].clone())],
            )
            .unwrap();
        assert_eq!(w_overlap[0], w_ops1[1]);
        assert_eq!(
            wc2.project_live().unwrap().plain_text(p_node).as_deref(),
            Some("ABC")
        );
    }
}

#[test]
fn d1_undo_deleted_paragraph_does_not_double_retained_text_both_engines() {
    for (seed, codec) in [(501u128, Codec::LoroV1), (502u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc = test_scope(seed);
        let manifest = Digest([0xD1; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg
            .allocate_exclusive(sc.doc_id, format!("d1-{seed}"))
            .unwrap();
        let peer = lease.peer();
        let j = SqliteJournal::open(
            dir.path().join(format!("d1-{seed}.sqlite")),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD100 + seed),
            caps(),
            lease,
            j,
        )
        .unwrap();

        let p1 = EntityId(Uuid::from_u128(0xED10 + seed));
        let orig = |grp: u128, src: ActionSource| LocalOrigin {
            doc_id: sc.doc_id,
            account_id: sc.account_id,
            peer,
            action_group: Uuid::from_u128(0xD1A0 + grp),
            source: src,
            role: DocumentRole::Editor,
        };

        client
            .apply_local_edit(
                orig(1, ActionSource::UserEdit),
                Intent::CreateNode {
                    id: p1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        client
            .apply_local_edit(
                orig(1, ActionSource::UserEdit),
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: String::from("hello"),
                },
            )
            .unwrap();
        assert_eq!(
            client.project_live().unwrap().plain_text(p1).as_deref(),
            Some("hello")
        );

        // Delete the paragraph (group 2), then undo deleting it -> MUST restore "hello", NOT "hellohello"!
        client
            .apply_local_edit(
                orig(2, ActionSource::UserEdit),
                Intent::DeleteNode { id: p1 },
            )
            .unwrap();
        assert!(!client.project_live().unwrap().nodes.contains_key(&p1));

        client
            .undo_local_edit(orig(3, ActionSource::Undo))
            .expect("D1: undo of deleted paragraph must succeed");
        assert_eq!(
            client.project_live().unwrap().plain_text(p1).as_deref(),
            Some("hello"),
            "D1 ({codec:?}): undoing a deleted paragraph MUST NOT double its retained text!"
        );
    }
}

#[test]
fn d2_undo_identical_character_deletes_only_actors_own_crdt_char_both_engines() {
    for (seed, codec) in [(511u128, Codec::LoroV1), (512u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc_a = test_scope(seed);
        let sc_b = JournalScope {
            account_id: ActorId(Uuid::from_u128(0xB200 + seed)),
            region: sc_a.region,
            doc_id: sc_a.doc_id,
        };
        let manifest = Digest([0xD2; 32]);
        let room_scope = RoomScope {
            tenant_id: TenantId(Uuid::from_u128(0x9D20 + seed)),
            workspace_id: WorkspaceId(Uuid::from_u128(0x9D21 + seed)),
            doc_id: sc_a.doc_id,
            region: sc_a.region,
        };
        let key = RoomCipherKey::new(
            sc_a.region,
            KeyId(Uuid::from_u128(0xDD20 + seed)),
            [0xD2; 32],
        );
        let blobs = InMemoryCheckpointBlobStore::new();
        let mut gen_eng = open_engine(
            EngineConfig {
                doc_id: sc_a.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest,
            },
            caps(),
        )
        .unwrap();
        let cp0 = gen_eng.checkpoint(Cut::Full).unwrap();
        let cp_rec = upload_and_verify_checkpoint(
            &blobs,
            &key,
            &OsRandom,
            room_scope,
            Uuid::from_u128(0xCD20 + seed),
            0,
            &cp0,
            BTreeMap::new(),
            CheckpointCutKind::Full,
        )
        .unwrap();
        let wal = InMemoryRoomWalStore::new(1_000);
        wal.create_room(
            RoomRow {
                scope: room_scope,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_rec.checkpoint_id),
                prev_checkpoint_id: None,
                manifest_digest: manifest,
                acl_generation: 1,
                restore_generation: Uuid::nil(),
                policy_rev: 1,
                writer_fence: 0,
                lease_owner: None,
                lease_until_ms: None,
                restore_fenced: false,
                is_vault: false,
                trashed: false,
            },
            cp_rec,
        )
        .unwrap();
        let mut room = RoomActor::open(
            room_scope,
            Uuid::from_u128(0x9D22 + seed),
            wal,
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key.clone(),
            caps(),
        )
        .unwrap();

        let mut reg = PeerRegistry::new();
        let lease_a = reg
            .allocate_exclusive(sc_a.doc_id, format!("d2-a-{seed}"))
            .unwrap();
        let lease_b = reg
            .allocate_exclusive(sc_b.doc_id, format!("d2-b-{seed}"))
            .unwrap();
        let peer_a = lease_a.peer();
        let peer_b = lease_b.peer();

        let mut client_a = SyncClient::open(
            sc_a,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD2A0 + seed),
            caps(),
            lease_a,
            SqliteJournal::open(
                dir.path().join(format!("d2a-{seed}.sqlite")),
                test_cipher_key(),
                Arc::new(OsRandom),
                None,
            )
            .unwrap(),
        )
        .unwrap();
        let mut client_b = SyncClient::open(
            sc_b,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD2B0 + seed),
            caps(),
            lease_b,
            SqliteJournal::open(
                dir.path().join(format!("d2b-{seed}.sqlite")),
                test_cipher_key(),
                Arc::new(OsRandom),
                None,
            )
            .unwrap(),
        )
        .unwrap();

        let mk_sock = |sid: u128, actor: ActorId, peer: PeerId| {
            CollabSocketSession::new(
                AuthenticatedSession {
                    session_id: Uuid::from_u128(sid),
                    scope: room_scope,
                    request_region: sc_a.region,
                    actor_id: actor,
                    role: DocumentRole::Editor,
                    bound_peer: peer,
                    acl_generation: 1,
                    restore_generation: Uuid::nil(),
                    expires_at_ms: None,
                    auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0000 + sid)),
                    tile_only: false,
                    revoked: false,
                },
                1_000,
            )
        };
        let mut sock_a = mk_sock(0xD201 + seed, sc_a.account_id, peer_a);
        let mut sock_b = mk_sock(0xD202 + seed, sc_b.account_id, peer_b);

        let sync_both = |ca: &mut SyncClient<SqliteJournal>,
                         sa: &mut CollabSocketSession,
                         cb: &mut SyncClient<SqliteJournal>,
                         sb: &mut CollabSocketSession,
                         rm: &mut RoomActor<_, _, _>,
                         t: u64| {
            let mut qa = ca.flush_pending_offers().unwrap();
            let mut qb = cb.flush_pending_offers().unwrap();
            for step in 0..8 {
                let mut na = Vec::new();
                let mut nb = Vec::new();
                for f in qa.drain(..) {
                    for m in sa.on_message(WsMessage::Binary(f), t + step, rm, &OsRandom) {
                        if let WsMessage::Binary(b) = m {
                            for act in ca.on_server_binary(&b, t + step, false).unwrap() {
                                if let ClientAction::SendBinary(x) = act {
                                    na.push(x);
                                }
                            }
                        }
                    }
                }
                for f in qb.drain(..) {
                    for m in sb.on_message(WsMessage::Binary(f), t + step, rm, &OsRandom) {
                        if let WsMessage::Binary(b) = m {
                            for act in cb.on_server_binary(&b, t + step, false).unwrap() {
                                if let ClientAction::SendBinary(x) = act {
                                    nb.push(x);
                                }
                            }
                        }
                    }
                }
                for m in sa.flush_room_queue(rm) {
                    if let WsMessage::Binary(b) = m {
                        for act in ca.on_server_binary(&b, t + step, false).unwrap() {
                            if let ClientAction::SendBinary(x) = act {
                                na.push(x);
                            }
                        }
                    }
                }
                for m in sb.flush_room_queue(rm) {
                    if let WsMessage::Binary(b) = m {
                        for act in cb.on_server_binary(&b, t + step, false).unwrap() {
                            if let ClientAction::SendBinary(x) = act {
                                nb.push(x);
                            }
                        }
                    }
                }
                qa = na;
                qb = nb;
                if qa.is_empty() && qb.is_empty() {
                    break;
                }
            }
        };

        // Connect both clients.
        for (c, s) in [(&mut client_a, &mut sock_a), (&mut client_b, &mut sock_b)] {
            let h = c.begin_connect(1_000, false).unwrap();
            for m in s.on_message(WsMessage::Binary(h), 1_000, &mut room, &OsRandom) {
                if let WsMessage::Binary(b) = m {
                    let _ = c.on_server_binary(&b, 1_001, false).unwrap();
                }
            }
        }

        let p1 = EntityId(Uuid::from_u128(0xED20 + seed));
        // Alice creates p1 and types "x".
        client_a
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc_a.doc_id,
                    account_id: sc_a.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0x11),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::CreateNode {
                    id: p1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        client_a
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc_a.doc_id,
                    account_id: sc_a.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0x12),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: String::from("x"),
                },
            )
            .unwrap();
        sync_both(
            &mut client_a,
            &mut sock_a,
            &mut client_b,
            &mut sock_b,
            &mut room,
            2_000,
        );

        // Bob appends an identical "x" -> both Alice and Bob see "xx".
        client_b
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc_b.doc_id,
                    account_id: sc_b.account_id,
                    peer: peer_b,
                    action_group: Uuid::from_u128(0x21),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: p1,
                    pos: 1,
                    text: String::from("x"),
                },
            )
            .unwrap();
        sync_both(
            &mut client_a,
            &mut sock_a,
            &mut client_b,
            &mut sock_b,
            &mut room,
            3_000,
        );
        assert_eq!(
            client_a.project_live().unwrap().plain_text(p1).as_deref(),
            Some("xx")
        );
        assert_eq!(
            client_b.project_live().unwrap().plain_text(p1).as_deref(),
            Some("xx")
        );

        // Concurrently BEFORE syncing:
        // - Alice undoes her "x" (must delete pos 0, Alice's CRDT char!)
        // - Bob deletes his own "x" (pos 1, Bob's CRDT char!)
        client_a
            .undo_local_edit(LocalOrigin {
                doc_id: sc_a.doc_id,
                account_id: sc_a.account_id,
                peer: peer_a,
                action_group: Uuid::from_u128(0x13),
                source: ActionSource::Undo,
                role: DocumentRole::Editor,
            })
            .unwrap();
        client_b
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc_b.doc_id,
                    account_id: sc_b.account_id,
                    peer: peer_b,
                    action_group: Uuid::from_u128(0x22),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextDelete {
                    target: p1,
                    pos: 1,
                    len: 1,
                },
            )
            .unwrap();

        sync_both(
            &mut client_a,
            &mut sock_a,
            &mut client_b,
            &mut sock_b,
            &mut room,
            4_000,
        );
        let server_text = room.project().unwrap().plain_text(p1).unwrap_or_default();
        let a_text = client_a
            .project_live()
            .unwrap()
            .plain_text(p1)
            .unwrap_or_default();
        let b_text = client_b
            .project_live()
            .unwrap()
            .plain_text(p1)
            .unwrap_or_default();
        assert_eq!(
            server_text, "",
            "D2 ({codec:?}): Alice undoing her 'x' while Bob deletes his 'x' MUST delete BOTH 'x's (not double-delete Bob's 'x')! server={server_text:?} a={a_text:?} b={b_text:?}"
        );
        assert_eq!(a_text, "");
        assert_eq!(b_text, "");
    }
}

#[test]
fn d4_over_1mib_snapshot_preserves_undo_oracle_and_does_not_delete_remote_work_both_engines() {
    for (seed, codec) in [(521u128, Codec::LoroV1), (522u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc = test_scope(seed);
        let manifest = Digest([0xD4; 32]);
        let mut reg = PeerRegistry::new();
        let lease_a = reg
            .allocate_exclusive(sc.doc_id, format!("d4-a-{seed}"))
            .unwrap();
        let peer_a = lease_a.peer();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD400 + seed),
            caps(),
            lease_a,
            SqliteJournal::open(
                dir.path().join(format!("d4-{seed}.sqlite")),
                test_cipher_key(),
                Arc::new(OsRandom),
                None,
            )
            .unwrap(),
        )
        .unwrap();

        // Build a > 1 MiB snapshot containing Alice's edit + > 1.1 MiB of remote Bob content.
        let p_alice = EntityId(Uuid::from_u128(0xED40 + seed));
        let p_bob = EntityId(Uuid::from_u128(0xED41 + seed));
        let b_node = client
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0xD401),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::CreateNode {
                    id: p_alice,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let b_txt = client
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0xD402),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: p_alice,
                    pos: 0,
                    text: String::from("alice-keep-undoable"),
                },
            )
            .unwrap();

        let mut remote = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(99),
                manifest,
            },
            caps(),
        )
        .unwrap();
        remote.import(&b_node.raw).unwrap();
        remote.import(&b_txt.raw).unwrap();
        let bob_origin = LocalOrigin {
            doc_id: sc.doc_id,
            account_id: ActorId(Uuid::from_u128(0xBB99)),
            peer: PeerId(99),
            action_group: Uuid::from_u128(0xD499),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        remote
            .transact(
                bob_origin,
                Intent::CreateNode {
                    id: p_bob,
                    parent: None,
                    index: Some(1),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        // Insert incompressible pseudo-random ASCII chunks until snapshot exceeds 1 MiB.
        let mut rng_state: u64 = 0x5EED_D400 + seed as u64;
        let mut bob_len = 0u32;
        let mut cp_large;
        loop {
            let mut chunk = String::with_capacity(64 * 1024);
            for _ in 0..(64 * 1024) {
                rng_state = rng_state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let ch = (b'a' + ((rng_state >> 33) % 26) as u8) as char;
                chunk.push(ch);
            }
            remote
                .transact(
                    bob_origin,
                    Intent::TextInsert {
                        target: p_bob,
                        pos: bob_len,
                        text: chunk,
                    },
                )
                .unwrap();
            bob_len += 64 * 1024;
            cp_large = remote.checkpoint(Cut::Full).unwrap();
            if cp_large.snapshot.len() > 1_100_000 {
                break;
            }
        }
        assert!(
            cp_large.snapshot.len() > maktab_protocol::collab::MAX_UPDATE_FRAME_BYTES,
            "D4 test setup: snapshot must exceed MAX_UPDATE_FRAME_BYTES (1 MiB), got {}",
            cp_large.snapshot.len()
        );

        // Install the > 1 MiB snapshot into Alice's SyncClient.
        let snap_payload = SnapshotPayload {
            checkpoint_id: Uuid::from_u128(0xD4CF),
            at_lsn: 50,
            stamp: cp_large.at.clone(),
            digest: Digest(maktab_crypto::sha256(&cp_large.snapshot)),
            size: cp_large.snapshot.len() as u64,
            manifest,
            pending_digest: None,
        };
        let _ = client.begin_connect(1_000, false).unwrap();
        let w = encode_frame(
            sc.doc_id,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xD455),
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 50,
                floor_lsn: 50,
                vector: cp_large.at.vector.clone(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let s = encode_frame(sc.doc_id, 1, 2, &FrameBody::Snapshot(snap_payload.clone())).unwrap();
        client.on_server_binary(&w, 1_001, false).unwrap();
        client.on_server_binary(&s, 1_002, false).unwrap();
        client
            .install_verified_snapshot(&snap_payload, cp_large)
            .expect("D4: installing >1 MiB snapshot must succeed");

        assert!(client.project_live().unwrap().nodes.contains_key(&p_bob));

        // Now Alice undoes her text edit -> MUST remove ONLY Alice's text and NEVER delete Bob's >1 MiB paragraph!
        client
            .undo_local_edit(LocalOrigin {
                doc_id: sc.doc_id,
                account_id: sc.account_id,
                peer: peer_a,
                action_group: Uuid::from_u128(0xD403),
                source: ActionSource::Undo,
                role: DocumentRole::Editor,
            })
            .expect("D4: undo after >1 MiB snapshot install must succeed");

        let live = client.project_live().unwrap();
        assert_eq!(
            live.plain_text(p_alice).as_deref().unwrap_or(""),
            "",
            "D4 ({codec:?}): Alice's own edit must be undone"
        );
        assert!(
            live.nodes.contains_key(&p_bob),
            "D4 ({codec:?}): undo after >1 MiB snapshot MUST NOT delete Bob's remote paragraph!"
        );
        assert_eq!(
            live.plain_text(p_bob).map(|t| t.len()),
            Some(bob_len as usize),
            "D4 ({codec:?}): Bob's >1 MiB remote text must remain completely intact!"
        );
    }
}

#[test]
fn d5_large_paste_splits_into_server_broadcast_valid_batches_and_undoes_as_one_step_both_engines() {
    for (seed, codec) in [(531u128, Codec::LoroV1), (532u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let sc = test_scope(seed);
        let manifest = Digest([0xD5; 32]);
        let room_scope = RoomScope {
            tenant_id: TenantId(Uuid::from_u128(0x9D50 + seed)),
            workspace_id: WorkspaceId(Uuid::from_u128(0x9D51 + seed)),
            doc_id: sc.doc_id,
            region: sc.region,
        };
        let key = RoomCipherKey::new(sc.region, KeyId(Uuid::from_u128(0xDD50 + seed)), [0xD5; 32]);
        let blobs = InMemoryCheckpointBlobStore::new();
        let mut gen_eng = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest,
            },
            caps(),
        )
        .unwrap();
        let cp0 = gen_eng.checkpoint(Cut::Full).unwrap();
        let cp_rec = upload_and_verify_checkpoint(
            &blobs,
            &key,
            &OsRandom,
            room_scope,
            Uuid::from_u128(0xCD50 + seed),
            0,
            &cp0,
            BTreeMap::new(),
            CheckpointCutKind::Full,
        )
        .unwrap();
        let wal = InMemoryRoomWalStore::new(1_000);
        wal.create_room(
            RoomRow {
                scope: room_scope,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_rec.checkpoint_id),
                prev_checkpoint_id: None,
                manifest_digest: manifest,
                acl_generation: 1,
                restore_generation: Uuid::nil(),
                policy_rev: 1,
                writer_fence: 0,
                lease_owner: None,
                lease_until_ms: None,
                restore_fenced: false,
                is_vault: false,
                trashed: false,
            },
            cp_rec,
        )
        .unwrap();
        let mut room = RoomActor::open(
            room_scope,
            Uuid::from_u128(0x9D52 + seed),
            wal,
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key.clone(),
            caps(),
        )
        .unwrap();

        let mut reg = PeerRegistry::new();
        let lease_a = reg
            .allocate_exclusive(sc.doc_id, format!("d5-a-{seed}"))
            .unwrap();
        let peer_a = lease_a.peer();
        let mut client_a = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD5A0 + seed),
            caps(),
            lease_a,
            SqliteJournal::open(
                dir.path().join(format!("d5a-{seed}.sqlite")),
                test_cipher_key(),
                Arc::new(OsRandom),
                None,
            )
            .unwrap(),
        )
        .unwrap();

        let mut sock_a = CollabSocketSession::new(
            AuthenticatedSession {
                session_id: Uuid::from_u128(0xD501 + seed),
                scope: room_scope,
                request_region: sc.region,
                actor_id: sc.account_id,
                role: DocumentRole::Editor,
                bound_peer: peer_a,
                acl_generation: 1,
                restore_generation: Uuid::nil(),
                expires_at_ms: None,
                auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_D501 + seed)),
                tile_only: false,
                revoked: false,
            },
            1_000,
        );
        let h = client_a.begin_connect(1_000, false).unwrap();
        for m in sock_a.on_message(WsMessage::Binary(h), 1_000, &mut room, &OsRandom) {
            if let WsMessage::Binary(b) = m {
                client_a.on_server_binary(&b, 1_001, false).unwrap();
            }
        }

        let p1 = EntityId(Uuid::from_u128(0xED50 + seed));
        client_a
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0xD501),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::CreateNode {
                    id: p1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();

        // 70 KiB paste (exceeds 64 KiB OFFER control-frame cap if unsplit!).
        let big_paste: String = (0..70_000)
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect();
        client_a
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer: peer_a,
                    action_group: Uuid::from_u128(0xD502),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: big_paste.clone(),
                },
            )
            .expect("D5: 70 KiB paste must split cleanly and journal");

        // Flush ALL offers through real binary CollabSocketSession -> RoomActor -> broadcast back!
        let frames = client_a
            .flush_pending_offers()
            .expect("D5: every split batch OFFER must encode within 64 KiB control limit");
        for f in frames {
            for m in sock_a.on_message(WsMessage::Binary(f), 2_000, &mut room, &OsRandom) {
                if let WsMessage::Binary(b) = m {
                    client_a.on_server_binary(&b, 2_001, false).unwrap();
                }
            }
        }
        for m in sock_a.flush_room_queue(&mut room) {
            if let WsMessage::Binary(b) = m {
                client_a.on_server_binary(&b, 2_002, false).unwrap();
            }
        }
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        assert_eq!(
            room.project().unwrap().plain_text(p1).as_deref(),
            Some(big_paste.as_str()),
            "D5 ({codec:?}): server must receive exact 70 KiB paste"
        );

        // ONE single undo must undo the ENTIRE 70 KiB paste!
        client_a
            .undo_local_edit(LocalOrigin {
                doc_id: sc.doc_id,
                account_id: sc.account_id,
                peer: peer_a,
                action_group: Uuid::from_u128(0xD503),
                source: ActionSource::Undo,
                role: DocumentRole::Editor,
            })
            .expect("D5: single undo of split 70 KiB paste must succeed");
        let u_frames = client_a.flush_pending_offers().unwrap();
        for f in u_frames {
            for m in sock_a.on_message(WsMessage::Binary(f), 3_000, &mut room, &OsRandom) {
                if let WsMessage::Binary(b) = m {
                    client_a.on_server_binary(&b, 3_001, false).unwrap();
                }
            }
        }
        for m in sock_a.flush_room_queue(&mut room) {
            if let WsMessage::Binary(b) = m {
                client_a.on_server_binary(&b, 3_002, false).unwrap();
            }
        }
        assert_eq!(client_a.save_status(), SaveStatus::Synced);
        assert_eq!(
            room.project()
                .unwrap()
                .plain_text(p1)
                .as_deref()
                .unwrap_or(""),
            "",
            "D5 ({codec:?}): ONE undo must remove the entire 70 KiB paste"
        );
    }
}

#[test]
fn d6_rust_journals_reject_stale_epoch_and_lower_lsn_checkpoint_saves() {
    let dir = tempfile::tempdir().unwrap();
    let sc = test_scope(540);
    let manifest = Digest([0xD6; 32]);
    let mk_cp = |epoch: u32, snap: &[u8]| maktab_protocol::collab::Checkpoint {
        at: maktab_protocol::collab::Stamp {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch,
            vector: vec![1, 2],
            frontier: vec![3, 4],
        },
        snapshot: snap.to_vec(),
        pending: None,
        manifest,
    };

    // 1. SQLite journal
    let mut sj = SqliteJournal::open(
        dir.path().join("d6.sqlite"),
        test_cipher_key(),
        Arc::new(OsRandom),
        None,
    )
    .unwrap();
    sj.acquire_writer_lease(sc, Uuid::from_u128(0xD601))
        .unwrap();
    sj.save_committed_checkpoint_atomic(sc, 10, &mk_cp(2, b"e2-lsn10"))
        .unwrap();
    assert!(
        sj.save_committed_checkpoint_atomic(sc, 99, &mk_cp(1, b"stale-e1"))
            .is_err(),
        "D6 (SQLite): older-epoch checkpoint save must be rejected"
    );
    assert!(
        sj.save_committed_checkpoint_atomic(sc, 5, &mk_cp(2, b"lower-lsn5"))
            .is_err(),
        "D6 (SQLite): lower-LSN checkpoint save in same epoch must be rejected"
    );
    let loaded = sj.load_doc(sc).unwrap().unwrap();
    assert_eq!(loaded.epoch, 2);
    assert_eq!(loaded.committed_lsn, 10);
    assert_eq!(loaded.committed_checkpoint.unwrap().snapshot, b"e2-lsn10");

    // 2. IndexedDB/OPFS journal
    let mut ij = IndexedDbOpfsJournal::open_shared(
        SharedOpfs::new(None),
        SharedIdbStore::new(),
        test_cipher_key(),
        Arc::new(OsRandom),
    );
    ij.acquire_writer_lease(sc, Uuid::from_u128(0xD602))
        .unwrap();
    ij.save_committed_checkpoint_atomic(sc, 10, &mk_cp(2, b"e2-lsn10"))
        .unwrap();
    assert!(
        ij.save_committed_checkpoint_atomic(sc, 99, &mk_cp(1, b"stale-e1"))
            .is_err(),
        "D6 (IDB/OPFS): older-epoch checkpoint save must be rejected"
    );
    assert!(
        ij.save_committed_checkpoint_atomic(sc, 5, &mk_cp(2, b"lower-lsn5"))
            .is_err(),
        "D6 (IDB/OPFS): lower-LSN checkpoint save in same epoch must be rejected"
    );
    let loaded_i = ij.load_doc(sc).unwrap().unwrap();
    assert_eq!(loaded_i.epoch, 2);
    assert_eq!(loaded_i.committed_lsn, 10);
    assert_eq!(loaded_i.committed_checkpoint.unwrap().snapshot, b"e2-lsn10");
}

#[test]
fn d9_lost_ack_followed_by_compaction_retires_outbox_on_duplicate_ack_both_engines() {
    for (seed, codec) in [(551u128, Codec::LoroV1), (552u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join(format!("d9-{seed}.sqlite"));
        let sc = test_scope(seed);
        let manifest = Digest([0xD9; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg
            .allocate_exclusive(sc.doc_id, format!("d9-{seed}"))
            .unwrap();
        let peer = lease.peer();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD900 + seed),
            caps(),
            lease,
            SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap(),
        )
        .unwrap();

        let p1 = EntityId(Uuid::from_u128(0xED90 + seed));
        let b1 = client
            .apply_local_edit(
                editor_origin(sc, peer),
                Intent::CreateNode {
                    id: p1,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        let b2 = client
            .apply_local_edit(
                editor_origin(sc, peer),
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: String::from("saved-before-compaction"),
                },
            )
            .unwrap();

        // Simulate server committing b1 (LSN 1), b2 (LSN 2), and Bob's edit (LSN 3), then
        // compacting at LSN 3, while Alice lost b2's ACK and only received snapshot at LSN 3
        // followed by a duplicate-receipt ACK(b2, lsn=2) when resending!
        let mut srv = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(99),
                manifest,
            },
            caps(),
        )
        .unwrap();
        srv.import(&b1.raw).unwrap();
        srv.import(&b2.raw).unwrap();
        // Server holds b1 (LSN 1) + b2 (LSN 2) + Bob's edit (LSN 3) in a compacted snapshot at
        // LSN 3; Alice lost ACKs before compaction, installs snapshot at LSN 3, then resends
        // b1 & b2 and receives duplicate-receipt ACKs with lsn <= committed_lsn!
        let _ = client.begin_connect(1_000, false).unwrap();
        let cp_at_3 = srv.checkpoint(Cut::Full).unwrap();
        let snap = SnapshotPayload {
            checkpoint_id: Uuid::from_u128(0xD9CF),
            at_lsn: 3,
            stamp: cp_at_3.at.clone(),
            digest: Digest(maktab_crypto::sha256(&cp_at_3.snapshot)),
            size: cp_at_3.snapshot.len() as u64,
            manifest,
            pending_digest: None,
        };
        let w = encode_frame(
            sc.doc_id,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xD955),
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                head_lsn: 3,
                floor_lsn: 3,
                vector: cp_at_3.at.vector.clone(),
                generation: 1,
                limits: WireLimits::default(),
                heartbeat_ms: 10_000,
            }),
        )
        .unwrap();
        let sf = encode_frame(sc.doc_id, 1, 2, &FrameBody::Snapshot(snap.clone())).unwrap();
        client.on_server_binary(&w, 1_001, false).unwrap();
        client.on_server_binary(&sf, 1_002, false).unwrap();
        client.install_verified_snapshot(&snap, cp_at_3).unwrap();

        // b1 & b2 are still Pending in outbox while committed_lsn == 3. Server answers
        // duplicate-receipt ACKs (lsn=1, lsn=2 <= committed_lsn=3).
        let dup_ack1 = encode_frame(
            sc.doc_id,
            1,
            3,
            &FrameBody::Ack(AckPayload {
                op_id: b1.op_id,
                lsn: 1,
                sha256: Digest(maktab_crypto::sha256(&b1.raw)),
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let dup_ack2 = encode_frame(
            sc.doc_id,
            1,
            4,
            &FrameBody::Ack(AckPayload {
                op_id: b2.op_id,
                lsn: 2,
                sha256: Digest(maktab_crypto::sha256(&b2.raw)),
                vector: Vec::new(),
            }),
        )
        .unwrap();
        client.on_server_binary(&dup_ack1, 1_003, false).unwrap();
        client.on_server_binary(&dup_ack2, 1_004, false).unwrap();

        assert!(
            !client.outbox().iter().any(|e| e.op_id == b2.op_id),
            "D9 ({codec:?}): ACK with lsn <= committed_lsn MUST retire outbox entry immediately!"
        );
        assert_eq!(
            client.save_status(),
            SaveStatus::Synced,
            "D9 ({codec:?}): client must reach Synced immediately after retiring covered ACK"
        );

        // Also verify durability across restart (b2 must remain pruned in SQLite!).
        let loaded = client.journal().load_doc(sc).unwrap().unwrap();
        assert!(
            !loaded.outbox.iter().any(|e| e.op_id == b2.op_id),
            "D9 ({codec:?}): retired outbox entry must be durably pruned in journal"
        );
    }
}

#[test]
fn d3_recovery_reapply_requires_branch_id_and_original_indices_across_restart_both_engines() {
    for (seed, codec) in [(0xD301u128, Codec::LoroV1), (0xD302u128, Codec::YrsV1)] {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("d3.sqlite");
        let sc = test_scope(seed);
        let manifest = Digest([0xD3; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg.allocate_exclusive(sc.doc_id, "d3-a").unwrap();
        let peer = lease.peer();
        let journal =
            SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD3A0 + seed),
            caps(),
            lease,
            journal,
        )
        .unwrap();

        let p = EntityId(Uuid::from_u128(0xD300_1111 + seed));
        client
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer,
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();

        let branch_id = Uuid::from_u128(0xD3BB_0001 + seed);
        let intent_a = Intent::TextInsert {
            target: p,
            pos: 0,
            text: String::from("A"),
        };
        let intent_b = Intent::TextInsert {
            target: p,
            pos: 1,
            text: String::from("B"),
        };
        let intent_c = Intent::TextInsert {
            target: p,
            pos: 2,
            text: String::from("C"),
        };

        // 1. Nil branch_id MUST be rejected so restarts can never silently collide on Uuid::nil().
        let nil_res = client.reapply_recovered_branch_selection(
            Uuid::nil(),
            DocumentRole::Editor,
            vec![(0, intent_a.clone())],
        );
        assert!(
            nil_res.is_err(),
            "D3 ({codec:?}): nil branch_id must be rejected"
        );

        // 2. Apply original indices [0 -> A, 1 -> B].
        let first_ids = client
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(0, intent_a.clone()), (1, intent_b.clone())],
            )
            .expect("D3: first selection [0, 1]");
        assert_eq!(first_ids.len(), 2);

        // 3. Restart the client from disk (last_recovery_branch is now None!).
        let journal_after = client.close(&mut reg);
        drop(journal_after);
        let lease2 = reg.allocate_exclusive(sc.doc_id, "d3-b").unwrap();
        let journal2 =
            SqliteJournal::open(&db_path, test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let mut client2 = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD3B0 + seed),
            caps(),
            lease2,
            journal2,
        )
        .unwrap();

        // 4. Apply overlapping selection [1 -> B, 2 -> C]: MUST reuse B's op_id, NEVER repeat
        //    A or B, and MUST apply C!
        let second_ids = client2
            .reapply_recovered_branch_selection(
                branch_id,
                DocumentRole::Editor,
                vec![(1, intent_b), (2, intent_c)],
            )
            .expect("D3: overlapping selection [1, 2] after restart");
        assert_eq!(second_ids.len(), 2);
        assert_eq!(
            second_ids[0], first_ids[1],
            "D3 ({codec:?}): index 1 (B) must reuse its durable op_id across restart"
        );
        assert_ne!(
            second_ids[1], first_ids[0],
            "D3 ({codec:?}): index 2 (C) must get a fresh op_id"
        );
        assert_ne!(
            second_ids[1], first_ids[1],
            "D3 ({codec:?}): index 2 (C) must get a fresh op_id"
        );
        assert_eq!(
            client2.project_live().unwrap().plain_text(p).as_deref(),
            Some("ABC"),
            "D3 ({codec:?}): [A,B] then restart then [B,C] must yield exactly \"ABC\" (no repeat of A/B, no skip of C)"
        );
    }
}

#[test]
fn d5_oversized_non_splittable_intent_rejected_before_journaling_both_engines() {
    for (seed, codec) in [(0xD551u128, Codec::LoroV1), (0xD552u128, Codec::YrsV1)] {
        let sc = test_scope(seed);
        let manifest = Digest([0xD5; 32]);
        let mut reg = PeerRegistry::new();
        let lease = reg.allocate_exclusive(sc.doc_id, "d5-oversize").unwrap();
        let peer = lease.peer();
        let journal =
            SqliteJournal::open_in_memory(test_cipher_key(), Arc::new(OsRandom), None).unwrap();
        let mut client = SyncClient::open(
            sc,
            codec,
            COLLAB_SCHEMA_VERSION,
            1,
            manifest,
            1,
            1,
            Uuid::from_u128(0xD5A0 + seed),
            caps(),
            lease,
            journal,
        )
        .unwrap();

        let err = client
            .apply_local_edit(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sc.account_id,
                    peer,
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("huge_meta"),
                    value: Some("M".repeat(70 * 1024)),
                },
            )
            .expect_err("D5: 70 KiB non-splittable metadata must fail before journaling");
        assert_eq!(err, JournalError::BudgetExceeded);
        assert!(
            client.outbox().is_empty(),
            "D5 ({codec:?}): rejected oversized intent must leave outbox completely empty"
        );
    }
}

#[test]
fn replay_survivors_must_match_before_advancing_the_cursor() {
    fn check(mut journal: impl OfflineJournal) {
        let scope = test_scope(831);
        journal
            .acquire_writer_lease(scope, Uuid::from_u128(44))
            .unwrap();
        let row = CommittedRemoteRow {
            lsn: 1,
            epoch: 1,
            op_id: maktab_protocol::OperationId(Uuid::from_u128(12)),
            raw: vec![1, 2, 3],
        };
        journal
            .append_committed_remote_and_prune_outbox_atomic(scope, &row, None)
            .unwrap();
        journal
            .save_doc_meta(scope, 1, 0, PeerId(22), 0, 0)
            .unwrap();
        let mut conflict = row.clone();
        conflict.raw.push(4);
        assert_eq!(
            journal.append_committed_remote_and_prune_outbox_atomic(scope, &conflict, None),
            Err(JournalError::CorruptStorage)
        );
        assert_eq!(journal.load_doc(scope).unwrap().unwrap().committed_lsn, 0);
        journal
            .append_committed_remote_and_prune_outbox_atomic(scope, &row, None)
            .unwrap();
        let state = journal.load_doc(scope).unwrap().unwrap();
        assert_eq!(state.committed_lsn, 1);
        assert_eq!(state.remote_tail, vec![row]);
    }
    let dir = tempfile::tempdir().unwrap();
    check(
        SqliteJournal::open(
            dir.path().join("replay.sqlite"),
            test_cipher_key(),
            Arc::new(OsRandom),
            None,
        )
        .unwrap(),
    );
    check(IndexedDbOpfsJournal::new(
        InMemoryOpfs::new(None),
        test_cipher_key(),
        Arc::new(OsRandom),
    ));
}
