//! S05-02 offline journal (SQLite WAL + IndexedDB/OPFS), pending sidecar compaction,
//! quota exhaustion, two-tab leases, shallow epoch recovery, denial isolation, revocation,
//! and resync tests.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::PeerRegistry;
use maktab_collab::open_engine;
use maktab_crypto::OsRandom;
use maktab_protocol::collab::{
    decode_frame, encode_frame, AckPayload, ActionSource, Codec, Cut, Digest, EntityId,
    ErrorPayload, FrameBody, Intent, LocalOrigin, NeedReason, PeerId, ResetPayload, ResetReason,
    SyncState, SyncStatusLabel, WelcomePayload, WireErrorCode, WireLimits, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{ActorId, DocumentId, DocumentRole, HomeRegion, KeyId};
use maktab_sdk::collab::{
    build_recovery_diff, export_recovery_copy, guard_no_prefloor_import, reconnect_backoff_ms,
    select_intents_for_replay, ClientAction, ReceiptMap, SaveStatus, SyncClient,
};
use maktab_sdk::journal::indexed_db::IndexedDbOpfsJournal;
use maktab_sdk::journal::opfs::InMemoryOpfs;
use maktab_sdk::journal::sqlite::SqliteJournal;
use maktab_sdk::journal::{JournalCipherKey, JournalError, JournalScope, OfflineJournal};
use std::collections::{BTreeMap, BTreeSet};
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
    JournalCipherKey {
        key_id: KeyId(Uuid::from_u128(0x7777)),
        key: [0x3Cu8; 32],
    }
}

fn caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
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

    // Server ACK transitions status from "Saved on device" to "Synced / تمت المزامنة".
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
    let ack = encode_frame(
        sc.doc_id,
        1,
        2,
        &FrameBody::Ack(AckPayload {
            op_id: b1.op_id,
            lsn: 1,
            sha256: Digest(maktab_crypto::sha256(&b1.raw)),
            vector: reopened.live_stamp().vector,
        }),
    )
    .unwrap();
    reopened.on_server_binary(&ack, 1200, false).unwrap();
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

    // Import B before A into a standalone client engine, save checkpoint with pending sidecar,
    // verify sidecar persisted, then import A and verify next checkpoint clears sidecar!
    client
        .import_committed_checked(1, 1, batch_b.op_id, &batch_b.raw)
        .unwrap();
    let cp_with_pending = client.persist_local_checkpoint().unwrap();
    assert!(
        cp_with_pending.pending.is_some(),
        "checkpoint with withheld predecessor A must save pending sidecar B"
    );

    // Deliver A -> resolves pending B -> next checkpoint clears sidecar (`None`)!
    client
        .import_committed_checked(1, 2, batch_a.op_id, &batch_a.raw)
        .unwrap();
    let cp_cleared = client.persist_local_checkpoint().unwrap();
    assert!(
        cp_cleared.pending.is_none(),
        "next checkpoint after A arrives must clear pending sidecar"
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
    let paths: Vec<String> = {
        use maktab_sdk::journal::opfs::OpfsBackend;
        journal.opfs().list_files().unwrap()
    };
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
    receipts.0.insert((b_lost_ack.op_id, 1), 5);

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

    // Fresh PeerId allocated on epoch 2; lost-ACK op reconciled out of unsent replay candidates!
    assert_eq!(client.epoch(), 2);
    assert_ne!(client.peer(), old_peer);
    assert!(branch.reconciled_op_ids.contains(&b_lost_ack.op_id));
    assert_eq!(branch.unsent_outbox.len(), 1);
    assert_eq!(branch.unsent_outbox[0].op_id, b_unsent.op_id);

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

    // Viewer cannot replay recovery branch (no recovery path bypasses authorization).
    let mut selected = BTreeSet::new();
    selected.insert(b_unsent.op_id);
    assert!(select_intents_for_replay(&diff, &selected, DocumentRole::Viewer, false).is_err());
    assert!(export_recovery_copy(&diff, sc.doc_id, false, false).is_err());

    let intents = select_intents_for_replay(&diff, &selected, DocumentRole::Editor, false).unwrap();
    let reapplied = client
        .reapply_recovered_intents(DocumentRole::Editor, intents)
        .expect("reapply selected intents");
    assert_eq!(reapplied.len(), 1);
    assert_ne!(
        reapplied[0].op_id, b_unsent.op_id,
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
