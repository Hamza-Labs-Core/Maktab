//! S05-02 chaos crash replay, lease fencing, compaction fallback, shallow epoch
//! transition, and PostgreSQL 16 WAL integration tests.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_crypto::{CryptoError, OsRandom, SecureRandom};
use maktab_protocol::collab::{
    encode_frame, ActionSource, Codec, Cut, Digest, EntityId, FrameBody, HelloPayload, Intent,
    LocalOrigin, OfferMetadata, PeerId, PresencePayload, WireErrorCode, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    seal_collab_payload, serve_authenticated_checkpoint_download, upload_and_verify_checkpoint,
    AuthSessionRef, AuthenticatedSession, CheckpointCutKind, CheckpointDownloadRequest,
    CollabPayloadKind, CollabSocketSession, CompactionConfig, InMemoryCheckpointBlobStore,
    InMemoryOutboxConsumer, InMemoryRoomWalStore, PostgresRoomWalStore, RoomActor, RoomCipherKey,
    RoomOutbound, RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard, WalFault, WsMessage,
    ACCESS_RECHECK_INTERVAL_MS, SEALED_MANIFEST_MARKER_JSON,
};
use maktab_server::db::{COLLAB_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, SET_COLLAB_ROLE_SQL};
use maktab_server::MIGRATIONS;
use postgres::{Client, NoTls};
use std::collections::BTreeMap;
use std::sync::{Barrier, Mutex, OnceLock};
use uuid::Uuid;

struct DetRng(std::sync::atomic::AtomicU8);
impl SecureRandom for DetRng {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        let base = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok((0..len)
            .map(|i| {
                base.wrapping_add((i as u8).wrapping_mul(13))
                    .wrapping_add(7)
            })
            .collect())
    }
}

fn scope(seed: u128) -> RoomScope {
    RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x5100 + seed)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x5200 + seed)),
        doc_id: DocumentId(Uuid::from_u128(0x5300 + seed)),
        region: HomeRegion::MeKsa,
    }
}

fn cipher_key(region: HomeRegion) -> RoomCipherKey {
    RoomCipherKey::new(region, KeyId(Uuid::from_u128(0xD502)), [0xA5u8; 32])
}

fn make_actor_session_with_auth(
    scope: RoomScope,
    id: u128,
    actor_id: ActorId,
    peer: u64,
    auth_session: AuthSessionRef,
) -> AuthenticatedSession {
    AuthenticatedSession {
        session_id: Uuid::from_u128(0x6000 + id),
        scope,
        request_region: scope.region,
        actor_id,
        role: DocumentRole::Editor,
        bound_peer: PeerId(peer),
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        expires_at_ms: None,
        auth_session,
        tile_only: false,
        revoked: false,
    }
}

fn make_actor_session(
    scope: RoomScope,
    id: u128,
    actor_id: ActorId,
    peer: u64,
) -> AuthenticatedSession {
    make_actor_session_with_auth(
        scope,
        id,
        actor_id,
        peer,
        AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0000 + id)),
    )
}

fn make_session(scope: RoomScope, id: u128, peer: u64) -> AuthenticatedSession {
    make_actor_session(scope, id, ActorId(Uuid::from_u128(0x7000 + id)), peer)
}

fn create_room_world(
    seed: u128,
) -> (
    RoomScope,
    RoomCipherKey,
    InMemoryRoomWalStore,
    InMemoryCheckpointBlobStore,
    RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>,
) {
    let sc = scope(seed);
    let key = cipher_key(sc.region);
    let rng = DetRng(std::sync::atomic::AtomicU8::new(1));
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let manifest = Digest([0x77; 32]);
    let mut eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps,
    )
    .unwrap();
    let cp = eng.checkpoint(Cut::Full).unwrap();
    let blobs = InMemoryCheckpointBlobStore::new();
    let cp_id = Uuid::from_u128(0x8000 + seed);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &rng,
        sc,
        cp_id,
        0,
        &cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let wal = InMemoryRoomWalStore::new(50_000);
    wal.create_room(
        RoomRow {
            scope: sc,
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
    let actor = RoomActor::open(
        sc,
        Uuid::from_u128(0x9100 + seed),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps,
    )
    .unwrap();
    (sc, key, wal, blobs, actor)
}

fn recovery_page(
    wal: &InMemoryRoomWalStore,
    session: &AuthenticatedSession,
    query: &maktab_protocol::mobile::RecoveryQuery,
) -> Result<maktab_protocol::mobile::RecoveryPage, WireErrorCode> {
    let body = serde_json::to_vec(query).unwrap();
    let reply = maktab_server::collab::checkpoint::mobile_recovery_page(wal, session, &body)?;
    assert!(reply.len() <= maktab_protocol::mobile::MAX_RECOVERY_PAGE_BYTES);
    Ok(serde_json::from_slice(&reply).unwrap())
}

fn recovery_world() -> (
    InMemoryRoomWalStore,
    AuthenticatedSession,
    maktab_protocol::mobile::RecoveryQuery,
) {
    let (scope, _, original, _, _) = create_room_world(51);
    let mut room = original.load_room(scope).unwrap().unwrap();
    let id = room.checkpoint_id.unwrap();
    let mut record = original.load_checkpoint(scope, id).unwrap().unwrap();
    room.epoch = 2;
    room.prev_checkpoint_id = Some(Uuid::from_u128(88));
    room.head_lsn = 7;
    room.floor_lsn = 7;
    record.epoch = 2;
    record.stamp.epoch = 2;
    record.at_lsn = 7;
    let wal = InMemoryRoomWalStore::new(50_000);
    wal.create_room(room, record).unwrap();
    (
        wal,
        make_session(scope, 1, 15),
        maktab_protocol::mobile::RecoveryQuery {
            old_epoch: 1,
            epoch: 2,
            floor_lsn: 7,
            checkpoint_id: Uuid::nil(),
            operations: vec![],
        },
    )
}

#[test]
fn mobile_descriptor_refreshes_deadline_and_only_receipt_queries_require_write() {
    let (wal, mut session, mut query) = recovery_world();
    session.expires_at_ms = Some(wal.now_ms());
    wal.set_auth_session_deadline(session.auth_session, wal.now_ms() + 10_000);
    assert!(recovery_page(&wal, &session, &query).is_ok());
    for role in [DocumentRole::Viewer, DocumentRole::Commenter] {
        session.role = role;
        assert!(recovery_page(&wal, &session, &query)
            .unwrap()
            .receipts
            .is_empty());
        query
            .operations
            .push(maktab_protocol::OperationId(Uuid::from_u128(3)));
        assert_eq!(
            recovery_page(&wal, &session, &query).err(),
            Some(WireErrorCode::Denied)
        );
        query.operations.clear();
    }
    wal.set_member_access(session.scope, session.actor_id, true, Some(wal.now_ms()));
    assert_eq!(
        recovery_page(&wal, &session, &query).err(),
        Some(WireErrorCode::Revoked)
    );
    wal.set_member_access(session.scope, session.actor_id, true, None);
    wal.revoke_auth_session(session.auth_session);
    assert_eq!(
        recovery_page(&wal, &session, &query).err(),
        Some(WireErrorCode::Revoked)
    );
}

#[test]
fn mobile_descriptor_must_match_the_current_download() {
    let (wal, session, mut query) = recovery_world();
    query.floor_lsn = 6;
    assert_eq!(
        recovery_page(&wal, &session, &query).err(),
        Some(WireErrorCode::StaleEpoch)
    );
    query.floor_lsn = 7;
    query.epoch = 3;
    assert_eq!(
        recovery_page(&wal, &session, &query).err(),
        Some(WireErrorCode::StaleEpoch)
    );
    query.epoch = 2;
    query.checkpoint_id = wal
        .load_room(session.scope)
        .unwrap()
        .unwrap()
        .prev_checkpoint_id
        .unwrap();
    assert_eq!(
        recovery_page(&wal, &session, &query).err(),
        Some(WireErrorCode::StaleEpoch)
    );
}

#[test]
fn mobile_recovery_budgets_apply_to_both_page_and_checkpoint() {
    use maktab_protocol::mobile::{
        MAX_MOBILE_CHECKPOINT_BYTES, MAX_RECOVERY_PAGE_BYTES, RECOVERY_PAGE_SIZE,
    };
    let (wal, session, mut query) = recovery_world();
    assert_eq!(
        maktab_server::collab::checkpoint::mobile_recovery_page(
            &wal,
            &session,
            &vec![0; MAX_RECOVERY_PAGE_BYTES + 1]
        ),
        Err(WireErrorCode::BudgetExceeded)
    );
    query.operations = vec![maktab_protocol::OperationId(Uuid::from_u128(3)); RECOVERY_PAGE_SIZE];
    assert_eq!(
        recovery_page(&wal, &session, &query)
            .unwrap()
            .receipts
            .len(),
        RECOVERY_PAGE_SIZE
    );
    query.operations.clear();
    let room = wal.load_room(session.scope).unwrap().unwrap();
    let mut record = wal
        .load_checkpoint(session.scope, room.checkpoint_id.unwrap())
        .unwrap()
        .unwrap();
    record.byte_len = u64::from(MAX_MOBILE_CHECKPOINT_BYTES) + 1;
    let oversized = InMemoryRoomWalStore::new(wal.now_ms());
    oversized.create_room(room, record).unwrap();
    assert_eq!(
        recovery_page(&oversized, &session, &query).err(),
        Some(WireErrorCode::BudgetExceeded)
    );
}

#[test]
fn default_compaction_preserves_unarchived_history() {
    assert!(!CompactionConfig::default().prune_covered_hot_rows);
}

/// A browser numbers its changes by the clock that they start at, and the first one is 0. One
/// letter takes the clock to 1, which is the number of the next change.
#[test]
fn a_writer_that_counts_from_zero_can_make_changes_of_one_operation() {
    let (sc, _, _, _, mut room) = create_room_world(52);
    let session = make_session(sc, 1, 11);
    let _ = room.handle_hello(
        session.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: session.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: session.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    )
    .unwrap();
    let mut offers = Vec::new();
    for (number, key) in ["title", "subtitle", "author"].into_iter().enumerate() {
        let counter = maktab_collab::verify::stamp_clocks(&client.stamp())
            .unwrap()
            .get(&session.bound_peer.0)
            .copied()
            .unwrap_or(0);
        assert_eq!(counter, number as u64, "each change is one operation");
        let batch = client
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: session.actor_id,
                    peer: session.bound_peer,
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from(key),
                    value: Some(String::from("x")),
                },
            )
            .unwrap();
        let offer = OfferMetadata::from_parts(
            batch.op_id,
            batch.peer,
            batch.base.clone(),
            serde_json::to_vec(&batch.intent).unwrap(),
            batch.raw.len(),
            Digest(maktab_crypto::sha256(&batch.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(counter);
        let answer =
            room.handle_client_offer(session.session_id, &offer, &batch.raw, counter, &OsRandom);
        assert!(
            matches!(
                answer.first(),
                Some(RoomOutbound::Control(FrameBody::Ack(ack))) if ack.lsn == counter + 1
            ),
            "change {counter}"
        );
        offers.push((offer, batch.raw));
    }

    // The same change is answered with its receipt. Under another id it is refused, also the
    // one that has the number 0.
    for (offer, raw) in &offers {
        let counter = offer.peer_counter.unwrap();
        let answer = room.handle_client_offer(session.session_id, offer, raw, counter, &OsRandom);
        assert!(matches!(
            answer.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(ack))) if ack.lsn == counter + 1
        ));
        let mut forged = offer.clone();
        forged.op_id = maktab_protocol::OperationId(Uuid::from_u128(0xF0 + u128::from(counter)));
        let answer = room.handle_client_offer(session.session_id, &forged, raw, counter, &OsRandom);
        assert!(matches!(
            answer.first(),
            Some(RoomOutbound::Control(FrameBody::Error(error)))
                if error.code == WireErrorCode::DuplicateConflict
        ));
    }
    assert_eq!(room.room().head_lsn, 3);
}

#[test]
fn chaos_crashes_before_commit_after_commit_before_ack_and_lease_fencing() {
    let (sc, key, wal, blobs, mut room) = create_room_world(1);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 11);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let s2 = make_session(sc, 2, 12);
    let _ = room.handle_hello(
        s2.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s2.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );

    let mut client_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let batch1 = client_eng
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let offer1 = OfferMetadata::from_parts(
        batch1.op_id,
        batch1.peer,
        batch1.base.clone(),
        serde_json::to_vec(&batch1.intent).unwrap(),
        batch1.raw.len(),
        Digest(maktab_crypto::sha256(&batch1.raw)),
        1,
    )
    .unwrap();

    // 1. Kill immediately BEFORE commit -> zero WAL rows, zero receipts, error returned.
    wal.set_fault(Some(WalFault::FailBeforeCommit));
    let r_fail = room.handle_client_offer(s1.session_id, &offer1, &batch1.raw, 1, &OsRandom);
    assert!(matches!(
        r_fail.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Unavailable
    ));
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 0);
    assert_eq!(wal.receipt_count(sc), 0);

    // 2. Kill AFTER commit BEFORE ACK -> WAL row + outbox committed durably, client gets error!
    wal.set_fault(Some(WalFault::FailAfterCommitBeforeAck));
    let r_crash = room.handle_client_offer(s1.session_id, &offer1, &batch1.raw, 1, &OsRandom);
    assert!(matches!(
        r_crash.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Unavailable
    ));
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 1);
    assert_eq!(wal.receipt_count(sc), 1);

    // 3. Advance clock past 15s lease -> a NEW room actor takes over, replays undispatched outbox,
    //    and the stale old room actor CANNOT advance head!
    wal.advance_clock_ms(20_000);
    let mut new_room = RoomActor::open(
        sc,
        Uuid::from_u128(0x9999),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps,
    )
    .expect("new owner takes over expired lease");
    assert_eq!(
        new_room.pending_outbox_events().len(),
        1,
        "crash between commit and publish must replay outbox on restart"
    );

    // Client retries batch1 on the new room -> receives original ACK (lsn=1), zero duplicate WAL rows!
    let _ = new_room.handle_hello(
        s1.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let r_dup = new_room.handle_client_offer(s1.session_id, &offer1, &batch1.raw, 1, &OsRandom);
    assert!(matches!(
        r_dup.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 1);

    // Mismatched op_id reuse (same op_id, different intent) is rejected!
    let mut bad_offer = offer1.clone();
    bad_offer.intent_json = serde_json::to_vec(&Intent::SetMetadata {
        key: String::from("k1"),
        value: Some(String::from("TAMPERED")),
    })
    .unwrap();
    let r_conflict =
        new_room.handle_client_offer(s1.session_id, &bad_offer, &batch1.raw, 1, &OsRandom);
    assert!(matches!(
        r_conflict.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::DuplicateConflict
    ));

    // Stale old room actor receives a valid edit from connected editor `s2` after failover
    // -> MUST hit the WAL fencing check and fail with `LeaseLost`!
    let mut stale_client_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s2.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let origin2 = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: s2.actor_id,
        peer: s2.bound_peer,
        action_group: Uuid::from_u128(2),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let batch2 = stale_client_eng
        .transact(
            origin2,
            Intent::SetMetadata {
                key: String::from("k2"),
                value: Some(String::from("v2")),
            },
        )
        .unwrap();
    let offer2 = OfferMetadata::from_parts(
        batch2.op_id,
        batch2.peer,
        batch2.base.clone(),
        serde_json::to_vec(&batch2.intent).unwrap(),
        batch2.raw.len(),
        Digest(maktab_crypto::sha256(&batch2.raw)),
        1,
    )
    .unwrap();
    let stale_res = room.handle_client_offer(s2.session_id, &offer2, &batch2.raw, 1, &OsRandom);
    assert!(
        matches!(
            stale_res.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::LeaseLost
        ),
        "expected LeaseLost from fenced stale room, got {stale_res:?}"
    );
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 1);
}

#[test]
fn full_compaction_fallback_on_corrupt_blob_and_shallow_epoch_transition() {
    let (sc, key, wal, blobs, mut room) = create_room_world(2);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 15);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );

    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let node_id = EntityId(Uuid::from_u128(0xE111));
    let b1 = client
        .transact(
            origin,
            Intent::CreateNode {
                id: node_id,
                parent: None,
                index: Some(0),
                node_kind: String::from("paragraph"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let _ = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);

    let b2 = client
        .transact(
            origin,
            Intent::TextInsert {
                target: node_id,
                pos: 0,
                text: String::from("مرحبا بالعالم"),
            },
        )
        .unwrap();
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap();
    let _ = room.handle_client_offer(s1.session_id, &o2, &b2.raw, 2, &OsRandom);

    // 1. Failed CAS during full compaction cleans up staged blob cleanly.
    let blobs_before = blobs.blob_count();
    wal.set_fault(Some(WalFault::FailBeforeCas));
    assert_eq!(
        room.compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: false,
            }
        )
        .err(),
        Some(WireErrorCode::LeaseLost)
    );
    assert_eq!(
        blobs.blob_count(),
        blobs_before,
        "staged blob must be cleaned up on failed CAS"
    );

    // 2. Verified full compaction preserves active epoch (1) and retains previous checkpoint.
    let full_res = room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: false,
            },
        )
        .expect("full compaction");
    assert_eq!(
        room.room().epoch,
        1,
        "full compaction must never increment epoch"
    );
    assert_eq!(room.room().floor_lsn, 2);

    // 3. Authenticated same-region checkpoint download verifies scope/region/auth; rejects cross-region.
    let dl_req = CheckpointDownloadRequest {
        scope: sc,
        request_region: HomeRegion::MeKsa,
        checkpoint_id: full_res.checkpoint.checkpoint_id,
        expected_epoch: 1,
        expected_codec: Codec::LoroV1,
        expected_manifest: Digest([0x77; 32]),
        expected_acl_generation: 1,
        expected_restore_generation: Uuid::nil(),
        current_acl_generation: 1,
        current_restore_generation: Uuid::nil(),
        restore_fenced: false,
        tile_only: false,
    };
    let dl =
        serve_authenticated_checkpoint_download(&dl_req, &full_res.checkpoint, &blobs, &key, caps)
            .expect("same-region download");
    assert_eq!(dl.at_lsn, 2);
    let mut wrong_reg = dl_req;
    wrong_reg.request_region = HomeRegion::Eu;
    assert_eq!(
        serve_authenticated_checkpoint_download(
            &wrong_reg,
            &full_res.checkpoint,
            &blobs,
            &key,
            caps
        ),
        Err(WireErrorCode::RegionMismatch)
    );

    // 4. Corrupt the latest checkpoint blob -> restarting the room falls back to previous
    //    verified checkpoint + WAL tail cleanly (NEVER opens an empty room!).
    blobs.corrupt_blob(&full_res.checkpoint.blob_handle);
    wal.advance_clock_ms(20_000);
    let reopened = RoomActor::open(
        sc,
        Uuid::from_u128(0x9200),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps,
    )
    .expect("fallback to previous verified checkpoint");
    assert!(reopened.recovered_from_fallback());
    assert_eq!(
        reopened.project().unwrap().plain_text(node_id).as_deref(),
        Some("مرحبا بالعالم")
    );

    // Corrupt BOTH latest and previous blobs -> MUST fail closed, NEVER open empty!
    let prev_handle = wal
        .load_checkpoint(sc, reopened.room().prev_checkpoint_id.unwrap())
        .unwrap()
        .unwrap()
        .blob_handle;
    blobs.corrupt_blob(&prev_handle);
    wal.advance_clock_ms(20_000);
    assert!(
        RoomActor::open(
            sc,
            Uuid::from_u128(0x9201),
            wal.clone(),
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key.clone(),
            caps,
        )
        .is_err(),
        "corrupt latest + previous checkpoints must fail closed"
    );
}

#[test]
fn shallow_transition_advances_epoch_and_fence_and_resets_old_sessions_and_presence_sheds() {
    let (sc, _key, wal, _blobs, mut room) = create_room_world(3);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 15);
    let s2 = make_session(sc, 2, 16);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let _ = room.handle_hello(
        s2.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s2.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );

    // Test presence shedding & lagging consumer disconnect with resumable cursor.
    room.set_subscriber_queue_cap(2);
    for tick in 1..=5 {
        room.handle_presence(
            s1.session_id,
            PresencePayload {
                session: s1.session_id,
                tick,
                focus: String::from("p:1"),
                selection: None,
                ghost: None,
                viewport: None,
                following: None,
            },
        );
    }
    assert!(room.subscriber(s2.session_id).unwrap().dropped_presence > 0);
    room.set_subscriber_queue_cap(64);
    let _ = room.drain_subscriber(s2.session_id);

    // Commit one edit so frontier is non-empty for shallow cut.
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = client
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("doc"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let _ = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    let _ = room.drain_subscriber(s1.session_id);
    let _ = room.drain_subscriber(s2.session_id);

    let cut_frontier = room.stamp().frontier;
    let old_fence = room.room().writer_fence;
    let res = room
        .compact_shallow(&OsRandom, cut_frontier)
        .expect("shallow epoch transition");
    assert_eq!(res.new_epoch, 2);
    assert!(res.new_fence > old_fence);
    // LSN is never reset or reused across epochs.
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 1);

    // The metadata page reconciles the old ACK only for the actor who wrote it.
    let query = maktab_protocol::mobile::RecoveryQuery {
        old_epoch: 1,
        epoch: 2,
        floor_lsn: 1,
        checkpoint_id: res.shallow_checkpoint.checkpoint_id,
        operations: vec![b1.op_id, maktab_protocol::OperationId(Uuid::from_u128(77))],
    };
    let page = recovery_page(&wal, &s1, &query).unwrap();
    assert_eq!(page.receipts, [1, 0]);
    let frame = maktab_crypto::base64url_decode(&page.snapshot).unwrap();
    let decoded = maktab_protocol::collab::decode_frame(&frame, Some(sc.doc_id)).unwrap();
    assert!(matches!(decoded.body, FrameBody::Snapshot(snapshot)
        if snapshot.checkpoint_id == query.checkpoint_id && snapshot.at_lsn == 1));
    assert_eq!(
        recovery_page(&wal, &s2, &query).err(),
        Some(WireErrorCode::Denied)
    );

    // Connected old-epoch subscribers receive RESET and are closed.
    let s2_msgs = room.drain_subscriber(s2.session_id);
    assert!(s2_msgs
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Reset(r)) if r.current_epoch == 2)));
    assert!(room.subscriber(s2.session_id).unwrap().closed);
}

// ---------------------------------------------------------------------------
// Production PostgreSQL 16 WAL, lease, RLS, compaction & restore-fence test
// ---------------------------------------------------------------------------

const LOGIN_ROLE: &str = "maktab_test_collab_wal_login";
const PG_SETUP_ADVISORY_KEY: i64 = 5_568_621_401_980_123_456;
static PG_DB_SETUP_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn seed_sealed_manifest(
    tx: &mut postgres::Transaction<'_>,
    sc: RoomScope,
    manifest_digest: Digest,
    src_blob_id: Uuid,
    key: &RoomCipherKey,
) {
    let enc_manifest = seal_collab_payload(
        key,
        &OsRandom,
        sc.tenant_id,
        sc.workspace_id,
        sc.doc_id,
        1,
        1,
        CollabPayloadKind::GenesisManifest,
        b"{}",
    )
    .expect("seal dummy manifest for test fixture");
    tx.execute(
        "INSERT INTO collab_manifests \
            (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, \
             manifest_ver, baseline_digest, manifest_json, dek_id, encrypted_manifest) \
         VALUES ($1, $2, $3, $4, $5, 1, $4, ($6::text)::jsonb, $7, $8)",
        &[
            &sc.tenant_id.0,
            &sc.workspace_id.0,
            &sc.doc_id.0,
            &manifest_digest.0.as_slice(),
            &src_blob_id,
            &SEALED_MANIFEST_MARKER_JSON,
            &key.dek_id.0,
            &enc_manifest.as_slice(),
        ],
    )
    .unwrap();
}

fn base_database_url() -> Option<String> {
    match std::env::var("DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            if std::env::var("MAKTAB_REQUIRE_POSTGRES").ok().as_deref() == Some("1") {
                panic!("MAKTAB_REQUIRE_POSTGRES=1 requires DATABASE_URL to be set");
            }
            None
        }
    }
}

fn login_pass() -> &'static str {
    static PASS: OnceLock<String> = OnceLock::new();
    PASS.get_or_init(|| {
        let bytes = OsRandom.generate(24).expect("random password");
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    })
}

fn with_db_name(base_url: &str, db_name: &str) -> String {
    let (prefix, _) = base_url.rsplit_once('/').expect("DATABASE_URL has /dbname");
    format!("{prefix}/{db_name}")
}

fn login_url(base_url: &str, db_name: &str) -> String {
    let rest = base_url
        .strip_prefix("postgres://")
        .or_else(|| base_url.strip_prefix("postgresql://"))
        .expect("postgres:// URL");
    let (_, host_and_db) = rest.split_once('@').expect("URL has credentials");
    let (host_port, _) = host_and_db.rsplit_once('/').expect("URL has /dbname");
    format!(
        "postgres://{LOGIN_ROLE}:{}@{host_port}/{db_name}",
        login_pass()
    )
}

#[test]
fn postgres_collab_wal_rls_leases_compaction_and_restore_fence() {
    let Some(base_url) = base_database_url() else {
        return;
    };

    let db_name = "maktab_s05_02_wal";
    let db_url = with_db_name(&base_url, db_name);
    let (mut admin, mut migrator) = {
        let _guard = PG_DB_SETUP_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
        admin
            .execute("SELECT pg_advisory_lock($1)", &[&PG_SETUP_ADVISORY_KEY])
            .expect("acquire postgres setup advisory lock");
        admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
            .unwrap();
        admin
            .batch_execute(&format!("CREATE DATABASE {db_name}"))
            .unwrap();
        let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
        for m in MIGRATIONS {
            migrator
                .batch_execute(m.sql)
                .unwrap_or_else(|e| panic!("apply {}: {e}", m.id));
        }
        migrator
            .batch_execute(&format!(
                "DO $$ BEGIN \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{LOGIN_ROLE}') THEN \
                         CREATE ROLE {LOGIN_ROLE} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                     END IF; \
                 END $$; \
                 ALTER ROLE {LOGIN_ROLE} NOINHERIT NOBYPASSRLS PASSWORD '{pw}'; \
                 GRANT {COLLAB_SERVICE_ROLE} TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
                 GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                 GRANT USAGE ON SCHEMA public TO {COLLAB_SERVICE_ROLE};",
                pw = login_pass()
            ))
            .unwrap();
        let _ = admin.execute("SELECT pg_advisory_unlock($1)", &[&PG_SETUP_ADVISORY_KEY]);
        (admin, migrator)
    };

    let sc = scope(99);
    let actor_id = Uuid::from_u128(0xAA99);
    let web_sid_99 = Uuid::from_u128(0x5E55_0099);
    let root_id = Uuid::from_u128(0xBB99);
    let dek_id = Uuid::from_u128(0xCC99);
    let upload_id = Uuid::from_u128(0xDD99);
    let op_id = Uuid::from_u128(0xEE99);
    let version_id = Uuid::from_u128(0xFF99);
    let obj_id = Uuid::from_u128(0x1199);
    let req_id = Uuid::from_u128(0x2299);
    let job_id = Uuid::from_u128(0x3399);
    let final_ref = [0x61u8; 32];
    let manifest_digest = Digest([0x77; 32]);
    let wrapped_dek = [0x88u8; 60];
    let salt = [0x11u8; 32];
    let stage_ref = [0x12u8; 32];
    let sealed_digest = [0x13u8; 32];
    let storage_mac = [0x14u8; 32];
    let req_mac = [0x15u8; 32];

    // Seed workspace, Standard item, published upload + version, and genesis manifest row.
    {
        let mut tx = migrator.transaction().unwrap();
        let t = sc.tenant_id.0.to_string();
        let w = sc.workspace_id.0.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
                    pg_catalog.set_config('maktab.region', 'me-ksa', true)",
            &[&t, &w],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO organizations (tenant_id) VALUES ($1)",
            &[&sc.tenant_id.0],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO org_identity_bindings \
                (tenant_id, org_handle, region, environment, identity_mode, enabled) \
             VALUES ($1, 'org-wal-99', 'me-ksa', 'qa', 'default_hamza_sso', true)",
            &[&sc.tenant_id.0],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO identities (id, iss, sub) \
             VALUES ($1, 'https://auth.example', 'sub-wal-99')",
            &[&actor_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO org_members (tenant_id, actor_id, role, status) \
             VALUES ($1, $2, 'member', 'active')",
            &[&sc.tenant_id.0, &actor_id],
        )
        .unwrap();
        let h_mac_99 = [0x91u8; 32];
        let s_mac_99 = [0x92u8; 32];
        let c_mac_99 = [0x93u8; 32];
        tx.execute(
            "INSERT INTO web_sessions \
                (handle_mac, session_id, tenant_id, actor_id, issuer, sid_mac, csrf_mac, \
                 assurance, auth_time, binding_ver, idle_until, absolute_until) \
             VALUES ($1, $2, $3, $4, 'https://auth.example', $5, $6, 2, now(), 1, \
                     now() + interval '30 minutes', now() + interval '4 hours')",
            &[
                &h_mac_99.as_slice(),
                &web_sid_99,
                &sc.tenant_id.0,
                &actor_id,
                &s_mac_99.as_slice(),
                &c_mac_99.as_slice(),
            ],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
             VALUES ($1, $2, 'me-ksa', 1073741824)",
            &[&sc.tenant_id.0, &sc.workspace_id.0],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind, active) \
             VALUES ($1, $2, $3, 'member', true)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &actor_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
             VALUES ($1, $2, $3, NULL, 'folder', 'Root', $4, 'standard')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &root_id, &actor_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
             VALUES ($1, $2, $3, $3, 0)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &root_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
             VALUES ($1, $2, $3, $4, 'nosos', 'Doc.docx', $5, 'standard')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &root_id, &actor_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
             VALUES ($1, $2, $3, $3, 0), ($1, $2, $4, $3, 1)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &root_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version, wrapped_dek) \
             VALUES ($1, $2, $3, 1, 'kms://me-ksa/cranl-ksa/key-1', 1, $4)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &dek_id, &wrapped_dek.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO uploads (tenant_id, workspace_id, op_id, actor_id, item_id, reserved, expires_at, request_mac, state) \
             VALUES ($1, $2, $3, $4, $5, 1024, now() + interval '1 hour', $6, 'open')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &op_id, &actor_id, &sc.doc_id.0, &req_mac.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO quarantine_uploads \
                (tenant_id, workspace_id, item_id, encryption_mode, version, upload_id, actor_id, \
                 state, engine, declared_bytes, acl_epoch, request_id, op_id, expires_at) \
             VALUES ($1, $2, $3, 'standard', 1, $4, $5, 'reserved', 'nosos', 128, 1, $6, $7, now() + interval '1 hour')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &upload_id, &actor_id, &req_id, &op_id],
        )
        .unwrap();
        tx.execute("UPDATE quarantine_uploads SET state = 'receiving' WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
        tx.execute(
            "UPDATE quarantine_uploads SET state = 'quarantined', actual_bytes = 128, dek_id = $3, staging_salt = $4, staging_ref = $5, sealed_digest = $6 \
              WHERE tenant_id = $1 AND upload_id = $2",
            &[&sc.tenant_id.0, &upload_id, &dek_id, &salt.as_slice(), &stage_ref.as_slice(), &sealed_digest.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt, job_id, lease_until) \
             VALUES ($1, $2, $3, 1, 1, $4, now() + interval '60 seconds')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &upload_id, &job_id],
        )
        .unwrap();
        tx.execute("UPDATE quarantine_uploads SET state = 'scanning', attempts = 1 WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
        tx.execute(
            "UPDATE parse_jobs SET verdict = 'complete' WHERE tenant_id = $1 AND job_id = $2",
            &[&sc.tenant_id.0, &job_id],
        )
        .unwrap();
        tx.execute("UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete' WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
        tx.execute(
            "INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, salt, chunk_count, total_len, encryption_mode) \
             VALUES ($1, $2, $3, $4, 1, 1, $5, $6, 1, 128, 'standard')",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &obj_id, &dek_id, &salt.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt, purpose, object_version, storage_mac, size_bytes, state, item_id, encryption_mode, purpose_code, schema_ver, sealed_digest) \
             VALUES ($1, $2, $3, $4, $5, 1, $6, 'original', 1, $7, 128, 'ready', $8, 'standard', 1, 1, $9)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &final_ref.as_slice(), &obj_id, &dek_id, &salt.as_slice(), &storage_mac.as_slice(), &sc.doc_id.0, &sealed_digest.as_slice()],
        )
        .unwrap();
        tx.execute("UPDATE quarantine_uploads SET state = 'published', final_ref = $3 WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id, &final_ref.as_slice()]).unwrap();
        tx.execute(
            "INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id, frontier, kind, original, snapshot, manifest, projection) \
             VALUES ($1, $2, $3, $4, 1, $5, $6, '\\x00'::bytea, 'import', $7, $7, $7, $7)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &version_id, &actor_id, &op_id, &final_ref.as_slice()],
        )
        .unwrap();
        let actor_s = actor_id.to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.actor_id', $1::text, true)",
            &[&actor_s],
        )
        .unwrap();
        let src_blob_id = Uuid::from_u128(0x4499);
        tx.execute(
            "INSERT INTO collab_sources (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key, source_item_id, source_version_seq, source_upload_id, source_final_ref) \
             VALUES ($1, $2, $3, 'docx', $4, 128, 't/1/w/2/b/3', $5, 1, $6, $7)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &src_blob_id, &final_ref.as_slice(), &sc.doc_id.0, &upload_id, &final_ref.as_slice()],
        )
        .unwrap();
        let seed_key = cipher_key(sc.region);
        seed_sealed_manifest(&mut tx, sc, manifest_digest, src_blob_id, &seed_key);
        tx.commit().unwrap();
    }

    // Connect as NOINHERIT collab login and verify role posture.
    let collab_url = login_url(&base_url, db_name);
    let pg_wal = PostgresRoomWalStore::new(Client::connect(&collab_url, NoTls).unwrap());
    pg_wal
        .verify_role_posture()
        .expect("NOINHERIT role posture");

    let key = cipher_key(sc.region);
    let blobs = InMemoryCheckpointBlobStore::new();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest: manifest_digest,
        },
        caps,
    )
    .unwrap();
    let genesis_cp = eng.checkpoint(Cut::Full).unwrap();
    let cp_id = Uuid::from_u128(0x8899);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        sc,
        cp_id,
        0,
        &genesis_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();

    pg_wal
        .create_room(
            RoomRow {
                scope: sc,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_id),
                prev_checkpoint_id: None,
                manifest_digest,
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
        .expect("create room in postgres");

    let mut room = RoomActor::open(
        sc,
        Uuid::from_u128(0x9911),
        pg_wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps,
    )
    .expect("open room actor on PostgresRoomWalStore");

    // Renew DB-clock lease succeeds.
    room.renew_lease().expect("renew DB-clock lease");

    // Admit one real edit atomically into Postgres WAL + receipt + outbox.
    let s1 = make_actor_session_with_auth(
        sc,
        1,
        ActorId(actor_id),
        25,
        AuthSessionRef::WebSession(web_sid_99),
    );
    let hello_out = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(hello_out
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = client
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("title"),
                value: Some(String::from("تقرير سري")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let ack = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        ack.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // First full compaction has prev = genesis (at_lsn = 0), so 0 rows are pruned
    // (keeping LSN 1 in WAL so fallback to genesis still recovers the exact document!).
    let comp1 = room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                ..CompactionConfig::default()
            },
        )
        .expect("first postgres full compaction");
    assert_eq!(comp1.pruned_rows, 0);
    assert!(room.wal().lookup_receipt(sc, b1.op_id).unwrap().is_some());

    // Both changes survive even after two full checkpoints.
    let b2 = client
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(2),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("subtitle"),
                value: Some(String::from("ثاني")),
            },
        )
        .unwrap();
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap();
    let ack2 = room.handle_client_offer(s1.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        ack2.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));
    let comp2 = room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                ..CompactionConfig::default()
            },
        )
        .expect("second postgres full compaction");
    assert_eq!(comp2.pruned_rows, 0);
    assert_eq!(
        migrator
            .query_one("SELECT count(*) FROM collab_changes", &[])
            .unwrap()
            .get::<_, i64>(0),
        2
    );
    assert!(room.wal().lookup_receipt(sc, b1.op_id).unwrap().is_some());
    assert!(room.wal().lookup_receipt(sc, b2.op_id).unwrap().is_some());

    // Verify RLS isolation: wrong workspace sees 0 rows in `collab_rooms`.
    {
        let mut check_client = Client::connect(&collab_url, NoTls).unwrap();
        let mut tx = check_client.transaction().unwrap();
        tx.execute(SET_COLLAB_ROLE_SQL, &[]).unwrap();
        tx.execute(PIN_SEARCH_PATH_SQL, &[]).unwrap();
        let t = sc.tenant_id.0.to_string();
        let other_w = Uuid::from_u128(0x9999_8888).to_string();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
                    pg_catalog.set_config('maktab.region', 'me-ksa', true)",
            &[&t, &other_w],
        )
        .unwrap();
        let count: i64 = tx
            .query_one("SELECT count(*) FROM collab_rooms", &[])
            .unwrap()
            .get(0);
        assert_eq!(count, 0, "RLS must hide collab_rooms across workspaces");
        tx.commit().unwrap();
    }

    // Fence workspace via restore fence -> lease renewal fails closed!
    migrator
        .execute(
            "UPDATE workspaces SET reconcile_pending = true WHERE tenant_id = $1 AND workspace_id = $2",
            &[&sc.tenant_id.0, &sc.workspace_id.0],
        )
        .unwrap();
    assert_eq!(room.renew_lease(), Err(WireErrorCode::Unavailable));

    drop(room);
    drop(migrator);
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"));
}

// ---------------------------------------------------------------------------
// Review round 1 & 2 regression tests (Items 2, 3, 5, 7, 8, 9, 10, 11, 14, 15, 22, 25, 27)
// ---------------------------------------------------------------------------

#[test]
fn full_compaction_fallback_with_production_pruning_enabled_recovers_exact_document() {
    let (sc, key, wal, blobs, mut room) = create_room_world(40);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 41);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );

    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let node_id = EntityId(Uuid::from_u128(0xE401));
    let mut commit = |room: &mut RoomActor<_, _, _>, intent: Intent, counter: u64| {
        let b = client.transact(origin, intent).unwrap();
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
        .with_peer_counter(counter);
        let res = room.handle_client_offer(s1.session_id, &o, &b.raw, counter, &OsRandom);
        assert!(matches!(
            res.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(_)))
        ));
    };

    commit(
        &mut room,
        Intent::CreateNode {
            id: node_id,
            parent: None,
            index: Some(0),
            node_kind: String::from("paragraph"),
            attrs: BTreeMap::new(),
        },
        1,
    );
    commit(
        &mut room,
        Intent::TextInsert {
            target: node_id,
            pos: 0,
            text: String::from("أولاً "),
        },
        2,
    );

    // Pruning BEFORE any prior verified checkpoint (prev_checkpoint_id is None) MUST fail!
    let fence = room.room().writer_fence;
    assert_eq!(
        wal.prune_covered_changes(sc, fence, 1),
        Err(WireErrorCode::DuplicateConflict)
    );

    let prod_cfg = CompactionConfig {
        batch_threshold: 1,
        tail_bytes_threshold: 1,
        prune_covered_hot_rows: true, // PRODUCTION PRUNING ON!
    };
    // Compaction 1 at LSN 2 (prev = genesis @ 0) -> prunes 0 rows!
    let cp1 = room.compact_full(&OsRandom, prod_cfg).expect("cp1");
    assert_eq!(cp1.pruned_rows, 0);
    // Attempting to prune past prev.at_lsn (0) MUST be rejected!
    assert_eq!(
        wal.prune_covered_changes(sc, fence, 2),
        Err(WireErrorCode::DuplicateConflict)
    );

    commit(
        &mut room,
        Intent::TextInsert {
            target: node_id,
            pos: "أولاً ".chars().count() as u32,
            text: String::from("ثانياً"),
        },
        3,
    );

    // Compaction 2 at LSN 3 (prev = cp1 @ 2) WITH PRODUCTION PRUNING ON:
    // prunes ONLY LSN 1..=2, keeping LSN 3 so fallback to cp1 @ 2 + tail LSN 3 recovers exact text!
    let cp2 = room.compact_full(&OsRandom, prod_cfg).expect("cp2");
    assert_eq!(cp2.pruned_rows, 2);

    // Corrupt latest checkpoint blob cp2 -> RoomActor::open MUST recover exact text via cp1 + LSN 3!
    blobs.corrupt_blob(&cp2.checkpoint.blob_handle);
    wal.advance_clock_ms(20_000);
    let reopened = RoomActor::open(
        sc,
        Uuid::from_u128(0x9402),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key,
        caps,
    )
    .expect("fallback with production pruning enabled must succeed");
    assert!(reopened.recovered_from_fallback());
    assert_eq!(
        reopened.project().unwrap().plain_text(node_id).as_deref(),
        Some("أولاً ثانياً")
    );
}

#[test]
fn shallow_publish_aborts_on_concurrent_head_advance_and_recovery_rejects_unexpected_tail_epoch() {
    let (sc, key, wal, blobs, mut room) = create_room_world(41);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 42);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: sc.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    // Commit H = 1 and H+1 = 2 under the SAME fence.
    for i in 1u64..=2 {
        let b = client
            .transact(
                origin,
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
        let r = room.handle_client_offer(s1.session_id, &o, &b.raw, i, &OsRandom);
        assert!(matches!(
            r.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == i
        ));
    }

    // Attempt shallow publication expecting head_lsn = 1 while head_lsn is now 2 under SAME fence!
    let cp_full = room.prepare_full_compaction().unwrap().checkpoint;
    let mut cp_shallow = cp_full.clone();
    cp_shallow.at.epoch = 2;
    let arch_id = Uuid::from_u128(0xA411);
    let shal_id = Uuid::from_u128(0xA412);
    let arch_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        sc,
        arch_id,
        1,
        &cp_full,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    let shal_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        sc,
        shal_id,
        1,
        &cp_shallow,
        BTreeMap::new(),
        CheckpointCutKind::Shallow,
    )
    .unwrap();
    wal.stage_checkpoint(sc, arch_rec).unwrap();
    wal.stage_checkpoint(sc, shal_rec).unwrap();
    let owner = room.room().lease_owner.unwrap();
    let fence = room.room().writer_fence;
    assert_eq!(
        wal.cas_publish_shallow_epoch(sc, owner, 1, fence, 1, arch_id, shal_id),
        Err(WireErrorCode::LeaseLost),
        "shallow publish MUST abort if H+1 committed under same fence!"
    );
    assert_eq!(wal.load_room(sc).unwrap().unwrap().epoch, 1);
    assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 2);

    // Unexpected epoch in WAL tail MUST be rejected during recovery!
    wal.tamper_wal_row_epoch(sc, 2, 99);
    wal.advance_clock_ms(20_000);
    assert_eq!(
        RoomActor::open(
            sc,
            Uuid::from_u128(0x9413),
            wal,
            blobs,
            TestRoomPolicyGuard::permissive(),
            key,
            caps,
        )
        .err(),
        Some(WireErrorCode::CorruptCheckpoint)
    );
}

#[test]
fn outbox_dispatch_marks_only_after_consumer_accepts_and_deduplicates_retries() {
    let (sc, key, wal, blobs, mut room) = create_room_world(42);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 43);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = client
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("outbox_k"),
                value: Some(String::from("v")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let _ = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);

    // Outbox event MUST NOT be marked dispatched until a durable consumer accepts it!
    assert_eq!(wal.read_undispatched_outbox(sc, &key).unwrap().len(), 1);
    let consumer = InMemoryOutboxConsumer::new();
    consumer.set_fail_next(true);
    assert_eq!(
        room.dispatch_pending_outbox(&consumer),
        Err(WireErrorCode::Unavailable)
    );
    assert_eq!(wal.read_undispatched_outbox(sc, &key).unwrap().len(), 1);

    // Even after room restart, undispatched outbox is still pending and NOT auto-marked!
    wal.advance_clock_ms(20_000);
    let mut reopened = RoomActor::open(
        sc,
        Uuid::from_u128(0x9422),
        wal.clone(),
        blobs,
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps,
    )
    .unwrap();
    assert_eq!(wal.read_undispatched_outbox(sc, &key).unwrap().len(), 1);

    // Pre-deliver the event to simulate crash-after-consumer-accept-before-mark: consumer
    // deduplicates by event_id and dispatch marks it dispatched cleanly!
    let ev = wal.read_undispatched_outbox(sc, &key).unwrap().remove(0);
    maktab_server::collab::OutboxConsumer::accept_event(&consumer, sc, &ev).unwrap();
    let dispatched = reopened.dispatch_pending_outbox(&consumer).unwrap();
    assert_eq!(dispatched, vec![ev.event_id]);
    assert_eq!(
        consumer.accepted_count(),
        1,
        "consumer must deduplicate event_id"
    );
    assert_eq!(wal.read_undispatched_outbox(sc, &key).unwrap().len(), 0);
}

#[test]
fn uncertain_checkpoint_cas_commit_preserves_live_blob_while_unreachable_staged_blob_cleans_up() {
    let (sc, key, wal, blobs, mut room) = create_room_world(43);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 44);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut client = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = client
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("uncertain"),
                value: Some(String::from("must_survive")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let _ = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);

    // 1. Pre-CAS failure (provably unreachable staged blob) -> blob IS cleaned up.
    let before_fail = blobs.blob_count();
    wal.set_fault(Some(WalFault::FailBeforeCas));
    assert!(room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: false,
            }
        )
        .is_err());
    assert_eq!(blobs.blob_count(), before_fail);

    // 2. Uncertain commit (`CommitThenFailReturn`): DB committed checkpoint pointer, then
    //    returned a transport error -> compactor MUST reread DB state and NOT delete the live blob!
    wal.set_fault(Some(WalFault::CommitThenFailReturn));
    assert_eq!(
        room.compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: false,
            }
        )
        .err(),
        Some(WireErrorCode::Unavailable)
    );
    assert_eq!(blobs.blob_count(), before_fail + 1);

    // Reopen room -> latest checkpoint loads cleanly WITHOUT falling back!
    wal.advance_clock_ms(20_000);
    let reopened = RoomActor::open(
        sc,
        Uuid::from_u128(0x9432),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps,
    )
    .expect("live checkpoint blob must remain intact after uncertain commit");
    assert!(!reopened.recovered_from_fallback());
    assert_eq!(
        reopened
            .project()
            .unwrap()
            .metadata
            .get("uncertain")
            .map(String::as_str),
        Some("must_survive")
    );
}

#[test]
fn room_and_journal_cipher_keys_redact_debug_and_support_zeroizing() {
    let k1 = RoomCipherKey::new(
        HomeRegion::MeKsa,
        KeyId(Uuid::from_u128(0x1111)),
        [0x11u8; 32],
    );
    let dbg = format!("{k1:?}");
    assert!(dbg.contains("[redacted]"));
    assert!(!dbg.contains("17, 17, 17"));
    let k2 = k1.rotate(KeyId(Uuid::from_u128(0x2222)), [0x22u8; 32]);
    assert_eq!(k2.dek_id, KeyId(Uuid::from_u128(0x2222)));
    assert_eq!(
        k2.key_for(KeyId(Uuid::from_u128(0x1111))),
        Some(&[0x11u8; 32])
    );
    assert_eq!(
        k2.key_for(KeyId(Uuid::from_u128(0x2222))),
        Some(&[0x22u8; 32])
    );
}

// ---------------------------------------------------------------------------
// Shared PostgreSQL 16 test harness for Items 2, 3, 5, 7, 8, 10, 11, 14, 15
// ---------------------------------------------------------------------------

struct PgCollabFixture {
    admin_url: String,
    db_name: String,
    db_url: String,
    collab_url: String,
    scope: RoomScope,
    folder_id: Uuid,
    actor_id: Uuid,
    web_session_id: Uuid,
    manifest_digest: Digest,
    key: RoomCipherKey,
    blobs: InMemoryCheckpointBlobStore,
}

impl PgCollabFixture {
    fn create(db_name: &str, seed: u128) -> Option<Self> {
        let base_url = base_database_url()?;
        let db_url = with_db_name(&base_url, db_name);
        let mut migrator = {
            let _guard = PG_DB_SETUP_LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
            admin
                .execute("SELECT pg_advisory_lock($1)", &[&PG_SETUP_ADVISORY_KEY])
                .expect("acquire postgres setup advisory lock");
            admin
                .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
                .unwrap();
            admin
                .batch_execute(&format!("CREATE DATABASE {db_name}"))
                .unwrap();
            let mut migrator = Client::connect(&db_url, NoTls).expect("connect test db");
            for m in MIGRATIONS {
                migrator
                    .batch_execute(m.sql)
                    .unwrap_or_else(|e| panic!("apply {}: {e}", m.id));
            }
            migrator
                .batch_execute(&format!(
                    "DO $$ BEGIN \
                         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{LOGIN_ROLE}') THEN \
                             CREATE ROLE {LOGIN_ROLE} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
                         END IF; \
                     END $$; \
                     ALTER ROLE {LOGIN_ROLE} NOINHERIT NOBYPASSRLS PASSWORD '{pw}'; \
                     GRANT {COLLAB_SERVICE_ROLE} TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
                     GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
                     GRANT USAGE ON SCHEMA public TO {COLLAB_SERVICE_ROLE};",
                    pw = login_pass()
                ))
                .unwrap();
            let _ = admin.execute("SELECT pg_advisory_unlock($1)", &[&PG_SETUP_ADVISORY_KEY]);
            migrator
        };

        let sc = scope(seed);
        let actor_id = Uuid::from_u128(0xAA00 + seed);
        let web_session_id = Uuid::from_u128(0x5E55_A000 + seed);
        let root_id = Uuid::from_u128(0xBB00 + seed);
        let folder_id = Uuid::from_u128(0xBC00 + seed);
        let dek_id = Uuid::from_u128(0xCC00 + seed);
        let upload_id = Uuid::from_u128(0xDD00 + seed);
        let op_id = Uuid::from_u128(0xEE00 + seed);
        let version_id = Uuid::from_u128(0xFF00 + seed);
        let obj_id = Uuid::from_u128(0x1100 + seed);
        let req_id = Uuid::from_u128(0x2200 + seed);
        let job_id = Uuid::from_u128(0x3300 + seed);
        let src_blob_id = Uuid::from_u128(0x4400 + seed);
        let final_ref = [0x61u8; 32];
        let manifest_digest = Digest([0x77; 32]);
        let wrapped_dek = [0x88u8; 60];
        let salt = [0x11u8; 32];
        let stage_ref = [0x12u8; 32];
        let sealed_digest = [0x13u8; 32];
        let storage_mac = [0x14u8; 32];
        let req_mac = [0x15u8; 32];

        {
            let mut tx = migrator.transaction().unwrap();
            let t = sc.tenant_id.0.to_string();
            let w = sc.workspace_id.0.to_string();
            let a = actor_id.to_string();
            tx.execute(
                "SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
                        pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
                        pg_catalog.set_config('maktab.region', 'me-ksa', true), \
                        pg_catalog.set_config('maktab.actor_id', $3::text, true)",
                &[&t, &w, &a],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO organizations (tenant_id) VALUES ($1)",
                &[&sc.tenant_id.0],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
                 VALUES ($1, $2, 'me-ksa', 1073741824)",
                &[&sc.tenant_id.0, &sc.workspace_id.0],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO workspace_members (tenant_id, workspace_id, principal_id, kind, active) \
                 VALUES ($1, $2, $3, 'member', true)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &actor_id],
            )
            .unwrap();
            let org_handle = format!("org-fx-{seed}");
            let actor_sub = format!("sub-fx-{seed}");
            let h_mac = maktab_crypto::sha256(&web_session_id.as_bytes()[..]);
            let s_mac = maktab_crypto::sha256(&actor_id.as_bytes()[..]);
            let c_mac = [0x33u8; 32];
            tx.execute(
                "INSERT INTO org_identity_bindings \
                    (tenant_id, org_handle, region, environment, identity_mode, enabled) \
                 VALUES ($1, $2, 'me-ksa', 'qa', 'default_hamza_sso', true)",
                &[&sc.tenant_id.0, &org_handle],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO identities (id, iss, sub) \
                 VALUES ($1, 'https://auth.example', $2)",
                &[&actor_id, &actor_sub],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO org_members (tenant_id, actor_id, role, status) \
                 VALUES ($1, $2, 'member', 'active')",
                &[&sc.tenant_id.0, &actor_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO web_sessions \
                    (handle_mac, session_id, tenant_id, actor_id, issuer, sid_mac, csrf_mac, \
                     assurance, auth_time, binding_ver, idle_until, absolute_until) \
                 VALUES ($1, $2, $3, $4, 'https://auth.example', $5, $6, 2, now(), 1, \
                         now() + interval '30 minutes', now() + interval '4 hours')",
                &[
                    &h_mac.as_slice(),
                    &web_session_id,
                    &sc.tenant_id.0,
                    &actor_id,
                    &s_mac.as_slice(),
                    &c_mac.as_slice(),
                ],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
                 VALUES ($1, $2, $3, NULL, 'folder', 'Root', $4, 'standard')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &root_id, &actor_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 VALUES ($1, $2, $3, $3, 0)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &root_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
                 VALUES ($1, $2, $3, $4, 'folder', 'Sub', $5, 'standard')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &folder_id, &root_id, &actor_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 VALUES ($1, $2, $3, $3, 0), ($1, $2, $4, $3, 1)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &folder_id, &root_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO drive_items (tenant_id, workspace_id, item_id, parent_id, kind, name, owner_id, encryption_mode) \
                 VALUES ($1, $2, $3, $4, 'nosos', 'Doc.docx', $5, 'standard')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &folder_id, &actor_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO item_ancestors (tenant_id, workspace_id, ancestor_id, descendant_id, depth) \
                 VALUES ($1, $2, $3, $3, 0), ($1, $2, $4, $3, 1), ($1, $2, $5, $3, 2)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &folder_id, &root_id],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version, wrapped_dek) \
                 VALUES ($1, $2, $3, 1, 'kms://me-ksa/cranl-ksa/key-1', 1, $4)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &dek_id, &wrapped_dek.as_slice()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO uploads (tenant_id, workspace_id, op_id, actor_id, item_id, reserved, expires_at, request_mac, state) \
                 VALUES ($1, $2, $3, $4, $5, 1024, now() + interval '1 hour', $6, 'open')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &op_id, &actor_id, &sc.doc_id.0, &req_mac.as_slice()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO quarantine_uploads \
                    (tenant_id, workspace_id, item_id, encryption_mode, version, upload_id, actor_id, \
                     state, engine, declared_bytes, acl_epoch, request_id, op_id, expires_at) \
                 VALUES ($1, $2, $3, 'standard', 1, $4, $5, 'reserved', 'nosos', 128, 1, $6, $7, now() + interval '1 hour')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &upload_id, &actor_id, &req_id, &op_id],
            )
            .unwrap();
            tx.execute("UPDATE quarantine_uploads SET state = 'receiving' WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
            tx.execute(
                "UPDATE quarantine_uploads SET state = 'quarantined', actual_bytes = 128, dek_id = $3, staging_salt = $4, staging_ref = $5, sealed_digest = $6 \
                  WHERE tenant_id = $1 AND upload_id = $2",
                &[&sc.tenant_id.0, &upload_id, &dek_id, &salt.as_slice(), &stage_ref.as_slice(), &sealed_digest.as_slice()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO parse_jobs (tenant_id, workspace_id, upload_id, profile_ver, attempt, job_id, lease_until) \
                 VALUES ($1, $2, $3, 1, 1, $4, now() + interval '60 seconds')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &upload_id, &job_id],
            )
            .unwrap();
            tx.execute("UPDATE quarantine_uploads SET state = 'scanning', attempts = 1 WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
            tx.execute(
                "UPDATE parse_jobs SET verdict = 'complete' WHERE tenant_id = $1 AND job_id = $2",
                &[&sc.tenant_id.0, &job_id],
            )
            .unwrap();
            tx.execute("UPDATE quarantine_uploads SET state = 'clean', verdict = 'complete' WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id]).unwrap();
            tx.execute(
                "INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, salt, chunk_count, total_len, encryption_mode) \
                 VALUES ($1, $2, $3, $4, 1, 1, $5, $6, 1, 128, 'standard')",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &obj_id, &dek_id, &salt.as_slice()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt, purpose, object_version, storage_mac, size_bytes, state, item_id, encryption_mode, purpose_code, schema_ver, sealed_digest) \
                 VALUES ($1, $2, $3, $4, $5, 1, $6, 'original', 1, $7, 128, 'ready', $8, 'standard', 1, 1, $9)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &final_ref.as_slice(), &obj_id, &dek_id, &salt.as_slice(), &storage_mac.as_slice(), &sc.doc_id.0, &sealed_digest.as_slice()],
            )
            .unwrap();
            tx.execute("UPDATE quarantine_uploads SET state = 'published', final_ref = $3 WHERE tenant_id = $1 AND upload_id = $2", &[&sc.tenant_id.0, &upload_id, &final_ref.as_slice()]).unwrap();
            tx.execute(
                "INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id, frontier, kind, original, snapshot, manifest, projection) \
                 VALUES ($1, $2, $3, $4, 1, $5, $6, '\\x00'::bytea, 'import', $7, $7, $7, $7)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &version_id, &actor_id, &op_id, &final_ref.as_slice()],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO collab_sources (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key, source_item_id, source_version_seq, source_upload_id, source_final_ref) \
                 VALUES ($1, $2, $3, 'docx', $4, 128, 't/1/w/2/b/3', $5, 1, $6, $7)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &src_blob_id, &final_ref.as_slice(), &sc.doc_id.0, &upload_id, &final_ref.as_slice()],
            )
            .unwrap();
            let seed_key = cipher_key(sc.region);
            seed_sealed_manifest(&mut tx, sc, manifest_digest, src_blob_id, &seed_key);
            tx.commit().unwrap();
        }

        let collab_url = login_url(&base_url, db_name);
        let key = cipher_key(sc.region);
        let blobs = InMemoryCheckpointBlobStore::new();
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        };
        let mut eng = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest: manifest_digest,
            },
            caps,
        )
        .unwrap();
        let genesis_cp = eng.checkpoint(Cut::Full).unwrap();
        let cp_id = Uuid::from_u128(0x8800 + seed);
        let cp_rec = upload_and_verify_checkpoint(
            &blobs,
            &key,
            &OsRandom,
            sc,
            cp_id,
            0,
            &genesis_cp,
            BTreeMap::new(),
            CheckpointCutKind::Full,
        )
        .unwrap();

        let pg_wal = PostgresRoomWalStore::new(Client::connect(&collab_url, NoTls).unwrap());
        pg_wal
            .create_room(
                RoomRow {
                    scope: sc,
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    epoch: 1,
                    head_lsn: 0,
                    floor_lsn: 0,
                    checkpoint_id: Some(cp_id),
                    prev_checkpoint_id: None,
                    manifest_digest,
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
            .expect("create room in postgres");

        Some(Self {
            admin_url: base_url,
            db_name: db_name.to_owned(),
            db_url,
            collab_url,
            scope: sc,
            folder_id,
            actor_id,
            web_session_id,
            manifest_digest,
            key,
            blobs,
        })
    }

    fn admin_db(&self) -> Client {
        Client::connect(&self.db_url, NoTls).expect("connect admin to test db")
    }

    fn collab_wal(&self) -> PostgresRoomWalStore {
        PostgresRoomWalStore::new(Client::connect(&self.collab_url, NoTls).expect("connect collab"))
    }

    fn session(&self, id: u128, peer: u64) -> AuthenticatedSession {
        make_actor_session_with_auth(
            self.scope,
            id,
            ActorId(self.actor_id),
            peer,
            AuthSessionRef::WebSession(self.web_session_id),
        )
    }

    fn seed_web_actor(
        &self,
        actor_id: Uuid,
        ws_kind: &str,
        member_expires_secs: Option<i64>,
        idle_secs: i64,
        abs_secs: i64,
    ) -> Uuid {
        let web_sid = Uuid::from_u128(actor_id.as_u128() ^ 0x5E55_0000_0000_0000);
        let sub = format!("sub-{}", actor_id.simple());
        let h_mac = maktab_crypto::sha256(web_sid.as_bytes());
        let s_mac = maktab_crypto::sha256(actor_id.as_bytes());
        let c_mac = [0x44u8; 32];
        let mut admin = self.admin_db();
        match member_expires_secs {
            Some(secs) => {
                admin
                    .execute(
                        "INSERT INTO workspace_members \
                            (tenant_id, workspace_id, principal_id, kind, active, expires_at) \
                         VALUES ($1, $2, $3, $4, true, pg_catalog.clock_timestamp() + make_interval(secs => $5::double precision))",
                        &[
                            &self.scope.tenant_id.0,
                            &self.scope.workspace_id.0,
                            &actor_id,
                            &ws_kind,
                            &(secs as f64),
                        ],
                    )
                    .unwrap();
            }
            None => {
                admin
                    .execute(
                        "INSERT INTO workspace_members \
                            (tenant_id, workspace_id, principal_id, kind, active) \
                         VALUES ($1, $2, $3, $4, true)",
                        &[
                            &self.scope.tenant_id.0,
                            &self.scope.workspace_id.0,
                            &actor_id,
                            &ws_kind,
                        ],
                    )
                    .unwrap();
            }
        }
        admin
            .execute(
                "INSERT INTO identities (id, iss, sub) \
                 VALUES ($1, 'https://auth.example', $2)",
                &[&actor_id, &sub],
            )
            .unwrap();
        let org_role = if ws_kind == "guest" {
            "guest"
        } else {
            "member"
        };
        admin
            .execute(
                "INSERT INTO org_members (tenant_id, actor_id, role, status) \
                 VALUES ($1, $2, $3, 'active')",
                &[&self.scope.tenant_id.0, &actor_id, &org_role],
            )
            .unwrap();
        admin
            .execute(
                "INSERT INTO web_sessions \
                    (handle_mac, session_id, tenant_id, actor_id, issuer, sid_mac, csrf_mac, \
                     assurance, auth_time, binding_ver, idle_until, absolute_until) \
                 VALUES ($1, $2, $3, $4, 'https://auth.example', $5, $6, 2, now(), 1, \
                         pg_catalog.clock_timestamp() + make_interval(secs => $7::double precision), \
                         pg_catalog.clock_timestamp() + make_interval(secs => $8::double precision))",
                &[
                    &h_mac.as_slice(),
                    &web_sid,
                    &self.scope.tenant_id.0,
                    &actor_id,
                    &s_mac.as_slice(),
                    &c_mac.as_slice(),
                    &(idle_secs as f64),
                    &(abs_secs as f64),
                ],
            )
            .unwrap();
        web_sid
    }

    fn open_room(
        &self,
        owner: Uuid,
        key: RoomCipherKey,
    ) -> Result<
        RoomActor<PostgresRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>,
        WireErrorCode,
    > {
        RoomActor::open(
            self.scope,
            owner,
            self.collab_wal(),
            self.blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key,
            EngineCapabilities {
                loro_enabled: true,
                yrs_enabled: false,
            },
        )
    }
}

impl Drop for PgCollabFixture {
    fn drop(&mut self) {
        if let Ok(mut admin) = Client::connect(&self.admin_url, NoTls) {
            let _ = admin.batch_execute(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.db_name
            ));
        }
    }
}

#[test]
fn postgres_acl_and_restore_generation_change_allows_reconnected_editor_and_blocks_removed_user() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item2", 202) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9202), fx.key.clone())
        .unwrap();
    let initial_fence = room.room().writer_fence;
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    // Connect editor at acl_generation = 1.
    let s_old = fx.session(1, 21);
    let h_old = room.handle_hello(
        s_old.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s_old.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(h_old
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));

    // 1. Unrelated sharing change bumps workspaces.acl_epoch to 2 in Postgres!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE workspaces SET acl_epoch = 2 WHERE tenant_id = $1 AND workspace_id = $2",
                &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0],
            )
            .unwrap();
    }

    // Old session is immediately cut off; removed user attempting to reconnect with old generation=1 is blocked.
    assert_eq!(room.sync_access_from_store().unwrap(), 1);
    let mut client = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s_old.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = client
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: s_old.actor_id,
                peer: s_old.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("after_share"),
                value: Some(String::from("saved_immediately")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let old_denied = room.handle_client_offer(s_old.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        old_denied.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Revoked
    ));

    // Reconnected editor with live acl_generation = 2 saves IMMEDIATELY on the SAME lease (same writer_fence)!
    let mut s_reconn = fx.session(2, 21);
    s_reconn.acl_generation = 2;
    let hello2 = room.handle_hello(
        s_reconn.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s_reconn.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 2,
            capabilities: 1,
        },
    );
    assert!(hello2
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let ack1 = room.handle_client_offer(s_reconn.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(
        matches!(ack1.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1),
        "editor must save immediately after sharing change without a new lease, got {ack1:?}"
    );
    assert_eq!(room.room().writer_fence, initial_fence);

    // 2. Same verification for restore_generation change + lease renewal!
    let new_restore_gen = Uuid::from_u128(0xABCD_EF01);
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE workspaces SET restore_generation = $3 WHERE tenant_id = $1 AND workspace_id = $2",
                &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0, &new_restore_gen],
            )
            .unwrap();
    }
    room.renew_lease()
        .expect("renew updates restore_generation");
    assert_eq!(room.room().restore_generation, new_restore_gen);

    let mut s_post_restore = fx.session(3, 21);
    s_post_restore.acl_generation = 2;
    s_post_restore.restore_generation = new_restore_gen;
    let h_post = room.handle_hello(
        s_post_restore.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s_post_restore.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 1,
            generation: 2,
            capabilities: 1,
        },
    );
    assert!(h_post
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let b2 = client
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: s_post_restore.actor_id,
                peer: s_post_restore.bound_peer,
                action_group: Uuid::from_u128(2),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("after_restore_gen"),
                value: Some(String::from("ok")),
            },
        )
        .unwrap();
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let ack2 = room.handle_client_offer(s_post_restore.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        ack2.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));
}

#[test]
fn postgres_socket_reconnect_preserves_continuous_peer_counter_and_replays_unacked_edit() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item3", 203) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9203), fx.key.clone())
        .unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let peer = PeerId(31);
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let s1 = fx.session(1, 31);
    let origin = LocalOrigin {
        doc_id: fx.scope.doc_id,
        account_id: s1.actor_id,
        peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    let has_welcome = |msgs: &[WsMessage]| {
        msgs.iter().any(|m| {
            matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Welcome(_))
            ))
        })
    };

    // Connection 1: HELLO + edit 1 (journaled counter = 1).
    let mut sock1 = CollabSocketSession::new(s1.clone(), 1_000);
    let h1 = encode_frame(
        fx.scope.doc_id,
        1,
        1,
        &FrameBody::Hello(HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        }),
    )
    .unwrap();
    let w1 = sock1.on_message(WsMessage::Binary(h1), 1_000, &mut room, &OsRandom);
    assert!(has_welcome(&w1), "HELLO 1 must return WELCOME, got {w1:?}");

    let b1 = eng
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("e1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let f1o = encode_frame(fx.scope.doc_id, 1, 2, &FrameBody::Offer(o1.clone())).unwrap();
    let f1u = encode_frame(fx.scope.doc_id, 1, 3, &FrameBody::Update(b1.raw.clone())).unwrap();
    let _ = sock1.on_message(WsMessage::Binary(f1o), 1_010, &mut room, &OsRandom);
    let r1 = sock1.on_message(WsMessage::Binary(f1u), 1_011, &mut room, &OsRandom);
    assert!(r1
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Ack(a)) if a.lsn == 1
        ))));
    // Disconnect connection 1 cleanly.
    let _ = sock1.on_message(WsMessage::Close, 1_020, &mut room, &OsRandom);

    // Connection 2: RECONNECT with the SAME actor and SAME peer on a fresh session_id!
    let s2 = fx.session(2, 31);
    let mut sock2 = CollabSocketSession::new(s2.clone(), 2_000);
    let h2 = encode_frame(
        fx.scope.doc_id,
        1,
        1,
        &FrameBody::Hello(HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        }),
    )
    .unwrap();
    let w2 = sock2.on_message(WsMessage::Binary(h2), 2_000, &mut room, &OsRandom);
    assert!(has_welcome(&w2), "HELLO 2 must return WELCOME, got {w2:?}");

    // 1. Replay unacknowledged edit 1 on the new socket -> original ACK (lsn=1), no duplicate row!
    let r1o = encode_frame(fx.scope.doc_id, 1, 2, &FrameBody::Offer(o1.clone())).unwrap();
    let r1u = encode_frame(fx.scope.doc_id, 1, 3, &FrameBody::Update(b1.raw.clone())).unwrap();
    let _ = sock2.on_message(WsMessage::Binary(r1o), 2_010, &mut room, &OsRandom);
    let replay_res = sock2.on_message(WsMessage::Binary(r1u), 2_011, &mut room, &OsRandom);
    assert!(replay_res
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Ack(a)) if a.lsn == 1
        ))));
    assert_eq!(room.room().head_lsn, 1);

    // 1b. Negative case (T2): a DIFFERENT actor resending the same op_id MUST get DuplicateConflict
    //     with zero ACK and zero new WAL/receipt row!
    let other_actor = Uuid::from_u128(0xAA00_9999);
    let other_web_sid = fx.seed_web_actor(other_actor, "member", None, 1_800, 14_400);
    let s_other = make_actor_session_with_auth(
        fx.scope,
        99,
        ActorId(other_actor),
        31,
        AuthSessionRef::WebSession(other_web_sid),
    );
    let mut sock_other = CollabSocketSession::new(s_other, 2_012);
    let h_other = encode_frame(
        fx.scope.doc_id,
        1,
        1,
        &FrameBody::Hello(HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        }),
    )
    .unwrap();
    let w_other = sock_other.on_message(WsMessage::Binary(h_other), 2_012, &mut room, &OsRandom);
    assert!(
        has_welcome(&w_other),
        "other actor HELLO must return WELCOME"
    );
    let o_dup_o = encode_frame(fx.scope.doc_id, 1, 2, &FrameBody::Offer(o1)).unwrap();
    let o_dup_u = encode_frame(fx.scope.doc_id, 1, 3, &FrameBody::Update(b1.raw)).unwrap();
    let _ = sock_other.on_message(WsMessage::Binary(o_dup_o), 2_013, &mut room, &OsRandom);
    let other_res = sock_other.on_message(WsMessage::Binary(o_dup_u), 2_014, &mut room, &OsRandom);
    assert!(other_res
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Error(e)) if e.code == WireErrorCode::DuplicateConflict
        ))));
    assert!(!other_res
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Ack(_))
        ))));
    assert_eq!(room.room().head_lsn, 1);
    let _ = sock_other.on_message(WsMessage::Close, 2_015, &mut room, &OsRandom);

    // 2. Refused edit (wrong policy_rev or bad intent) MUST NOT bump peer counter!
    let b2 = eng
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("e2"),
                value: Some(String::from("v2")),
            },
        )
        .unwrap();
    let refused_offer = OfferMetadata::from_parts(
        b2.op_id,
        peer,
        b2.base.clone(),
        serde_json::to_vec(&Intent::SetMetadata {
            key: String::from("WRONG_INTENT"),
            value: None,
        })
        .unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let ro = encode_frame(fx.scope.doc_id, 1, 4, &FrameBody::Offer(refused_offer)).unwrap();
    let ru = encode_frame(fx.scope.doc_id, 1, 5, &FrameBody::Update(b2.raw.clone())).unwrap();
    let _ = sock2.on_message(WsMessage::Binary(ro), 2_020, &mut room, &OsRandom);
    let refused_res = sock2.on_message(WsMessage::Binary(ru), 2_021, &mut room, &OsRandom);
    assert!(refused_res
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Denied
        ))));

    // 3. Valid edit 2 with continuous journaled counter = 2 commits cleanly at lsn = 2!
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let f2o = encode_frame(fx.scope.doc_id, 1, 6, &FrameBody::Offer(o2)).unwrap();
    let f2u = encode_frame(fx.scope.doc_id, 1, 7, &FrameBody::Update(b2.raw)).unwrap();
    let _ = sock2.on_message(WsMessage::Binary(f2o), 2_030, &mut room, &OsRandom);
    let r2 = sock2.on_message(WsMessage::Binary(f2u), 2_031, &mut room, &OsRandom);
    assert!(
        r2.iter()
            .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Ack(a)) if a.lsn == 2
            ))),
        "valid edit 2 after reconnect + replay + refusal must commit at lsn=2, got {r2:?}"
    );
    assert_eq!(room.room().head_lsn, 2);
}

#[test]
fn postgres_two_connection_commit_blocks_on_workspace_lock_and_rejects_after_acl_bump() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item5", 205) else {
        return;
    };
    let room = fx
        .open_room(Uuid::from_u128(0x9205), fx.key.clone())
        .unwrap();
    let fence = room.room().writer_fence;
    let lease_owner = room.room().lease_owner.unwrap();

    // Prepare a real encrypted commit payload.
    let commit_req = maktab_server::collab::WalCommitInput {
        scope: fx.scope,
        lease_owner,
        expected_fence: fence,
        expected_head_lsn: 0,
        expected_epoch: 1,
        expected_acl_generation: 1,
        expected_restore_generation: Uuid::nil(),
        expected_policy_rev: 1,
        op_id: maktab_protocol::OperationId(Uuid::from_u128(0x0505)),
        actor_id: ActorId(fx.actor_id),
        auth_session: AuthSessionRef::WebSession(fx.web_session_id),
        peer: PeerId(55),
        peer_counter: 1,
        peer_clock: 1,
        allows_equal_clock_delete: false,
        base_vector: Vec::new(),
        base_frontier: Vec::new(),
        intent_json: b"{}".to_vec(),
        raw: vec![1, 2, 3, 4],
        raw_sha256: Digest([0xAA; 32]),
        request_hash: Digest([0xBB; 32]),
        ack_vector: Vec::new(),
        outbox_event_id: Uuid::from_u128(0x0E05),
        outbox_payload: vec![9, 10],
    };

    // Connection 1 (Drive sharing tx) locks `workspaces FOR UPDATE` and bumps `acl_epoch = 2`
    // without committing yet.
    let mut conn1 = fx.admin_db();
    let mut share_tx = conn1.transaction().unwrap();
    share_tx
        .execute(
            "SELECT 1 FROM workspaces WHERE tenant_id = $1 AND workspace_id = $2 FOR UPDATE",
            &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0],
        )
        .unwrap();
    share_tx
        .execute(
            "UPDATE workspaces SET acl_epoch = 2 WHERE tenant_id = $1 AND workspace_id = $2",
            &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0],
        )
        .unwrap();

    // Phase 1: prove deterministically that `commit_change_atomic` acquires `FOR SHARE` on
    // `workspaces` (setting lock_timeout=100ms hits lock contention while share_tx holds lock!).
    {
        let mut probe_client = Client::connect(&fx.collab_url, NoTls).unwrap();
        probe_client
            .batch_execute("SET lock_timeout = '100ms'")
            .unwrap();
        let probe_wal = PostgresRoomWalStore::new(probe_client);
        let lock_res = probe_wal.commit_change_atomic(commit_req.clone(), &fx.key, &OsRandom);
        assert!(
            lock_res.is_err(),
            "commit_change_atomic must block on workspaces FOR SHARE while sharing holds FOR UPDATE"
        );
    }

    // Phase 2: Conn 2 starts `commit_change_atomic` on another thread (no lock timeout),
    // blocks on `workspaces FOR SHARE`, then Conn 1 commits `acl_epoch = 2`. Conn 2 MUST
    // unblock, observe `acl_epoch = 2 != 1`, and reject with `WireErrorCode::Revoked`!
    let barrier = Barrier::new(2);
    let collab_url = fx.collab_url.clone();
    let req_clone = commit_req.clone();
    let key_clone = fx.key.clone();
    let result = std::thread::scope(|s| {
        let handle = s.spawn(|| {
            let wal2 = PostgresRoomWalStore::new(Client::connect(&collab_url, NoTls).unwrap());
            barrier.wait();
            wal2.commit_change_atomic(req_clone, &key_clone, &OsRandom)
        });
        barrier.wait();
        share_tx.commit().unwrap();
        handle.join().unwrap()
    });
    assert_eq!(result.err(), Some(WireErrorCode::Revoked));
    assert_eq!(room.wal().load_room(fx.scope).unwrap().unwrap().head_lsn, 0);
    // Keep `room` alive past the concurrent test so its lease remained valid the whole time.
    let _ = room.room().writer_fence;
}

#[test]
fn postgres_trashed_item_and_trashed_parent_block_collab_until_restored() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item7", 207) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9207), fx.key.clone())
        .unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = fx.session(1, 71);
    let h1 = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(h1
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let mut client = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: fx.scope.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    let set_trashed = |item: Uuid, trashed: bool| {
        let mut admin = fx.admin_db();
        if trashed {
            admin
                .execute(
                    "UPDATE drive_items \
                        SET trashed_at = v.ts, purge_after = v.ts + interval '720 hours' \
                       FROM (SELECT now() AS ts) v \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                    &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0, &item],
                )
                .unwrap();
        } else {
            admin
                .execute(
                    "UPDATE drive_items SET trashed_at = NULL, purge_after = NULL \
                      WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
                    &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0, &item],
                )
                .unwrap();
        }
    };

    // 1. Trash the document itself -> renew, acquire, and commit ALL fail closed!
    set_trashed(fx.scope.doc_id.0, true);
    assert_eq!(room.renew_lease(), Err(WireErrorCode::Denied));
    assert_eq!(
        fx.open_room(Uuid::from_u128(0x9271), fx.key.clone()).err(),
        Some(WireErrorCode::Denied)
    );
    let b1 = client
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("t1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let r1 = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        r1.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e)))
            if matches!(e.code, WireErrorCode::Denied | WireErrorCode::Revoked)
    ));

    // Restore the document -> renew & commit work again!
    set_trashed(fx.scope.doc_id.0, false);
    room.renew_lease().expect("renew after restore");
    let _ = room.handle_hello(
        s1.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let ack1 = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        ack1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // 2. Trash the PARENT FOLDER -> renew, acquire, and commit ALL fail closed!
    set_trashed(fx.folder_id, true);
    assert_eq!(room.renew_lease(), Err(WireErrorCode::Denied));
    assert_eq!(
        fx.open_room(Uuid::from_u128(0x9272), fx.key.clone()).err(),
        Some(WireErrorCode::Denied)
    );
    let b2 = client
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("t2"),
                value: Some(String::from("v2")),
            },
        )
        .unwrap();
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r2 = room.handle_client_offer(s1.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        r2.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e)))
            if matches!(e.code, WireErrorCode::Denied | WireErrorCode::Revoked)
    ));

    // Restore parent folder -> renew & commit work again!
    set_trashed(fx.folder_id, false);
    room.renew_lease().expect("renew after parent restore");
    let _ = room.handle_hello(
        s1.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 1,
            generation: 1,
            capabilities: 1,
        },
    );
    let ack2 = room.handle_client_offer(s1.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        ack2.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));
}

#[test]
fn postgres_pruning_enforces_prev_checkpoint_and_shallow_exception() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item8", 208) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9208), fx.key.clone())
        .unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = fx.session(1, 81);
    let h1 = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(h1
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let mut client = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: fx.scope.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    // Commit LSN 1.
    let b1 = client
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("p1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let _ = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);

    // Runtime may never prune, even with a valid checkpoint. Exercise the
    // historical function's own guards below in this isolated test database.
    let mut owner = postgres::Client::connect(&fx.db_url, postgres::NoTls).unwrap();
    assert!(!owner
        .query_one(
            "SELECT has_function_privilege('maktab_collab', \
             'collab_prune_covered_changes(uuid,bigint,bigint)', 'EXECUTE')",
            &[],
        )
        .unwrap()
        .get::<_, bool>(0));
    owner
        .batch_execute(
            "BEGIN;
             DO $$ BEGIN
                 IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
                     EXECUTE format('GRANT maktab_collab_definer TO %I WITH INHERIT FALSE, SET TRUE',current_user);
                 END IF;
             END $$;
             SET LOCAL ROLE maktab_collab_definer;
             GRANT EXECUTE ON FUNCTION collab_prune_covered_changes(uuid,bigint,bigint) TO maktab_collab;
             RESET ROLE;
             DO $$ BEGIN
                 IF NOT (SELECT rolsuper FROM pg_roles WHERE rolname=current_user) THEN
                     EXECUTE format('REVOKE maktab_collab_definer FROM %I GRANTED BY %I',current_user,current_user);
                 END IF;
             END $$;
             COMMIT;",
        )
        .unwrap();
    drop(owner);
    // 1. Pruning with prev_checkpoint_id IS NULL MUST fail in Postgres!
    let fence1 = room.room().writer_fence;
    assert_eq!(
        room.wal().prune_covered_changes(fx.scope, fence1, 1),
        Err(WireErrorCode::DuplicateConflict)
    );

    // 2. Full compaction at LSN 1 sets prev = genesis@0 -> pruning up_to=1 MUST fail!
    let _ = room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: false,
            },
        )
        .unwrap();
    assert_eq!(
        room.wal().prune_covered_changes(fx.scope, fence1, 1),
        Err(WireErrorCode::DuplicateConflict)
    );

    // 3. Shallow epoch publish in Postgres succeeds with exact head_lsn=1 and allows
    //    shallow-epoch pruning of epoch-1 WAL row under the new writer_fence!
    let cut_frontier = room.stamp().frontier;
    let shallow_res = room
        .compact_shallow(&OsRandom, cut_frontier)
        .expect("postgres shallow transition");
    assert_eq!(shallow_res.new_epoch, 2);
    let pruned = room
        .wal()
        .prune_covered_changes(fx.scope, shallow_res.new_fence, 1)
        .expect("shallow-epoch exception permits pruning epoch < active.epoch covered by archived full checkpoint");
    assert_eq!(pruned, 1);

    // 4. Regression (found by randomized convergence test + Small-3): after pruning epoch-1 WAL
    //    row 1 and advancing collab_rooms.epoch to 2, reopening the room MUST decrypt the
    //    undispatched epoch-1 collab_outbox row using its own stored `collab_outbox.epoch`
    //    (NEVER falling back to `collab_rooms.epoch`), and tampering `collab_outbox.epoch` to 2
    //    MUST fail closed with `CorruptCheckpoint`!
    let mut admin = postgres::Client::connect(&fx.db_url, postgres::NoTls).unwrap();
    admin
        .execute(
            "UPDATE collab_rooms SET lease_until = pg_catalog.clock_timestamp() - interval '1 second'",
            &[],
        )
        .unwrap();
    drop(room);
    let reopened = fx
        .open_room(Uuid::from_u128(0x9209), fx.key.clone())
        .expect(
            "reopen after shallow epoch + WAL prune must decrypt undispatched epoch-1 outbox row",
        );
    assert_eq!(reopened.room().epoch, 2);
    assert_eq!(reopened.pending_outbox_events().len(), 1);
    drop(reopened);

    // Tamper `collab_outbox.epoch` to 2 (the current room epoch) and expire lease -> MUST fail explicitly!
    admin
        .execute(
            "UPDATE collab_outbox SET epoch = 2 WHERE doc_id = $1",
            &[&fx.scope.doc_id.0],
        )
        .unwrap();
    admin
        .execute(
            "UPDATE collab_rooms SET lease_until = pg_catalog.clock_timestamp() - interval '1 second'",
            &[],
        )
        .unwrap();
    let tampered_err = fx.open_room(Uuid::from_u128(0x920A), fx.key.clone());
    assert!(
        matches!(tampered_err, Err(WireErrorCode::CorruptCheckpoint)),
        "mismatched collab_outbox.epoch MUST fail explicitly with CorruptCheckpoint"
    );
}

#[test]
fn postgres_dek_rotation_reopens_pre_rotation_log_and_commits_under_new_dek() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item10", 210) else {
        return;
    };
    let k1 = fx.key.clone();
    let k2_id = KeyId(Uuid::from_u128(0xD502_0002));
    let k2 = k1.rotate(k2_id, [0xB6u8; 32]);

    let mut room = fx.open_room(Uuid::from_u128(0x9210), k1.clone()).unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = fx.session(1, 91);
    let h1 = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(h1
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
    let mut client = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: fx.scope.doc_id,
        account_id: s1.actor_id,
        peer: s1.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    // Edit 1 saved under K1.
    let b1 = client
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("before_rot"),
                value: Some(String::from("under_k1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let ack1 = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        ack1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Rotate live room key to K2 (retaining K1) and commit Edit 2 under K2!
    room.rotate_cipher_key(k2.clone());
    let b2 = client
        .transact(
            origin,
            Intent::SetMetadata {
                key: String::from("after_rot"),
                value: Some(String::from("under_k2")),
            },
        )
        .unwrap();
    let o2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let ack2 = room.handle_client_offer(s1.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        ack2.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));

    // Verify Postgres recorded K1 on LSN 1 and K2 on LSN 2!
    {
        let mut admin = fx.admin_db();
        let dek1: Uuid = admin
            .query_one(
                "SELECT dek_id FROM collab_changes WHERE doc_id = $1 AND lsn = 1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap()
            .get(0);
        let dek2: Uuid = admin
            .query_one(
                "SELECT dek_id FROM collab_changes WHERE doc_id = $1 AND lsn = 2",
                &[&fx.scope.doc_id.0],
            )
            .unwrap()
            .get(0);
        assert_eq!(dek1, k1.dek_id.0);
        assert_eq!(dek2, k2_id.0);
    }

    // Expire lease in Postgres so a fresh RoomActor opens using K2 (with retained K1) and replays BOTH edits!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms SET lease_until = now() - interval '1 second' WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
    }
    let reopened = fx.open_room(Uuid::from_u128(0x9211), k2).expect(
        "room with rotated key K2 retaining K1 must replay pre-rotation and post-rotation edits",
    );
    let doc = reopened.project().unwrap();
    assert_eq!(
        doc.metadata.get("before_rot").map(String::as_str),
        Some("under_k1")
    );
    assert_eq!(
        doc.metadata.get("after_rot").map(String::as_str),
        Some("under_k2")
    );

    // Without retained K1, opening MUST fail closed!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms SET lease_until = now() - interval '1 second' WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
    }
    let k2_only = RoomCipherKey::new(fx.scope.region, k2_id, [0xB6u8; 32]);
    assert!(
        fx.open_room(Uuid::from_u128(0x9212), k2_only).is_err(),
        "missing prior DEK must fail closed"
    );
}

#[test]
fn postgres_collab_role_cannot_bypass_lease_functions_via_direct_update() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_item11", 211) else {
        return;
    };
    let mut client = Client::connect(&fx.collab_url, NoTls).unwrap();
    let t = fx.scope.tenant_id.0.to_string();
    let w = fx.scope.workspace_id.0.to_string();
    for sql in [
        "UPDATE collab_rooms SET lease_owner = '00000000-0000-0000-0000-000000000001'::uuid WHERE doc_id = $1",
        "UPDATE collab_rooms SET writer_fence = 999 WHERE doc_id = $1",
        "UPDATE collab_rooms SET epoch = 99 WHERE doc_id = $1",
        "UPDATE collab_rooms SET policy_rev = 99 WHERE doc_id = $1",
    ] {
        let mut tx = client.transaction().unwrap();
        tx.execute(SET_COLLAB_ROLE_SQL, &[]).unwrap();
        tx.execute(PIN_SEARCH_PATH_SQL, &[]).unwrap();
        tx.execute(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1::text, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2::text, true), \
                    pg_catalog.set_config('maktab.region', 'me-ksa', true)",
            &[&t, &w],
        )
        .unwrap();
        let err = tx.execute(sql, &[&fx.scope.doc_id.0]).unwrap_err();
        assert_eq!(
            err.code().map(|c| c.code()),
            Some("42501"),
            "direct update `{sql}` must fail with insufficient_privilege (42501)"
        );
        tx.rollback().unwrap();
    }
}

#[test]
fn postgres_guest_expiry_and_web_session_logout_cut_off_idle_and_commit_tx() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_p1_1", 212) else {
        return;
    };
    let guest_id = Uuid::from_u128(0xAA00_2121);
    let guest_sid = fx.seed_web_actor(guest_id, "guest", Some(300), 1_800, 7_200);
    let web_sid = fx.web_session_id;

    let mut room = fx
        .open_room(Uuid::from_u128(0x9212), fx.key.clone())
        .unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s_guest = make_actor_session_with_auth(
        fx.scope,
        1,
        ActorId(guest_id),
        112,
        AuthSessionRef::WebSession(guest_sid),
    );
    let s_member = fx.session(2, 113);

    let mut guest_sock = CollabSocketSession::new(s_guest.clone(), 1_000);
    let mut member_sock = CollabSocketSession::new(s_member.clone(), 1_000);
    for (sock, peer) in [
        (&mut guest_sock, PeerId(112)),
        (&mut member_sock, PeerId(113)),
    ] {
        let h = encode_frame(
            fx.scope.doc_id,
            1,
            1,
            &FrameBody::Hello(HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer,
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            }),
        )
        .unwrap();
        let res = sock.on_message(WsMessage::Binary(h), 1_000, &mut room, &OsRandom);
        assert!(res
            .iter()
            .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Welcome(_))
            ))));
    }

    // 1. Unexpired guest commits edit 1 cleanly.
    let mut g_eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(112),
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = g_eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: ActorId(guest_id),
                peer: PeerId(112),
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("g1"),
                value: Some(String::from("ok")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let r1 = room.handle_client_offer(s_guest.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        r1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // 2. Guest's `workspace_members.expires_at` passes WITHOUT bumping `workspaces.acl_epoch`!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE workspace_members \
                    SET expires_at = pg_catalog.clock_timestamp() - interval '1 second' \
                  WHERE tenant_id = $1 AND workspace_id = $2 AND principal_id = $3",
                &[&fx.scope.tenant_id.0, &fx.scope.workspace_id.0, &guest_id],
            )
            .unwrap();
    }

    // Direct Postgres commit_change_atomic (expiry between validation and commit!) MUST fail
    // with Revoked against the DB clock and write ZERO WAL, receipt, or outbox rows!
    let commit_err = room.wal().commit_change_atomic(
        maktab_server::collab::WalCommitInput {
            scope: fx.scope,
            lease_owner: room.room().lease_owner.unwrap(),
            expected_fence: room.room().writer_fence,
            expected_head_lsn: 1,
            expected_epoch: 1,
            expected_acl_generation: 1,
            expected_restore_generation: Uuid::nil(),
            expected_policy_rev: 1,
            op_id: maktab_protocol::OperationId(Uuid::from_u128(0x0E12)),
            actor_id: ActorId(guest_id),
            auth_session: AuthSessionRef::WebSession(guest_sid),
            peer: PeerId(112),
            peer_counter: 2,
            peer_clock: 2,
            allows_equal_clock_delete: false,
            base_vector: Vec::new(),
            base_frontier: Vec::new(),
            intent_json: b"{}".to_vec(),
            raw: vec![1, 2, 3],
            raw_sha256: Digest([0xCC; 32]),
            request_hash: Digest([0xDD; 32]),
            ack_vector: Vec::new(),
            outbox_event_id: Uuid::from_u128(0x0F12),
            outbox_payload: vec![7],
        },
        &fx.key,
        &OsRandom,
    );
    assert_eq!(commit_err.err(), Some(WireErrorCode::Revoked));
    {
        let mut admin = fx.admin_db();
        let (wal_cnt, rec_cnt, out_cnt): (i64, i64, i64) = (
            admin
                .query_one(
                    "SELECT count(*) FROM collab_changes WHERE doc_id = $1",
                    &[&fx.scope.doc_id.0],
                )
                .unwrap()
                .get(0),
            admin
                .query_one(
                    "SELECT count(*) FROM collab_receipts WHERE doc_id = $1",
                    &[&fx.scope.doc_id.0],
                )
                .unwrap()
                .get(0),
            admin
                .query_one(
                    "SELECT count(*) FROM collab_outbox WHERE doc_id = $1",
                    &[&fx.scope.doc_id.0],
                )
                .unwrap()
                .get(0),
        );
        assert_eq!((wal_cnt, rec_cnt, out_cnt), (1, 1, 1));
    }

    // Idle guest socket is cut off on the 1 s recheck; unexpired member stays open!
    let g_tick = guest_sock.on_tick(1_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(g_tick.contains(&WsMessage::Close));
    assert!(guest_sock.is_closed());
    assert!(!member_sock.is_closed());

    // Duplicate-receipt retry by expired guest is also denied!
    let dup_denied = room.handle_client_offer(s_guest.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        dup_denied.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Revoked
    ));

    // 3. Logout (`web_sessions.revoked_at`) cuts off idle member socket on the next 1 s tick!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE web_sessions SET revoked_at = pg_catalog.clock_timestamp() \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &web_sid],
            )
            .unwrap();
    }
    let m_tick = member_sock.on_tick(1_000 + ACCESS_RECHECK_INTERVAL_MS * 2, &mut room);
    assert!(m_tick.contains(&WsMessage::Close));
    assert!(member_sock.is_closed());
}

#[test]
fn postgres_deleted_drive_item_cuts_off_idle_reader_and_denies_access() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_p2_3", 213) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9213), fx.key.clone())
        .unwrap();
    let mut viewer = fx.session(1, 114);
    viewer.role = DocumentRole::Viewer;
    let mut sock = CollabSocketSession::new(viewer.clone(), 1_000);
    let h = encode_frame(
        fx.scope.doc_id,
        1,
        1,
        &FrameBody::Hello(HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: viewer.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        }),
    )
    .unwrap();
    let w = sock.on_message(WsMessage::Binary(h), 1_000, &mut room, &OsRandom);
    assert!(w
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Welcome(_))
        ))));

    // Permanently delete the `drive_items` row in one transaction (matching drive/pg.rs:1272-1292)
    // while the reader socket is idle.
    {
        let mut admin = fx.admin_db();
        let mut tx = admin.transaction().unwrap();
        tx.execute(
            "DELETE FROM versions WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
            &[
                &fx.scope.tenant_id.0,
                &fx.scope.workspace_id.0,
                &fx.scope.doc_id.0,
            ],
        )
        .unwrap();
        tx.execute(
            "DELETE FROM uploads WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
            &[
                &fx.scope.tenant_id.0,
                &fx.scope.workspace_id.0,
                &fx.scope.doc_id.0,
            ],
        )
        .unwrap();
        tx.execute(
            "DELETE FROM item_ancestors \
              WHERE tenant_id = $1 AND workspace_id = $2 \
                AND (descendant_id = $3 OR ancestor_id = $3)",
            &[
                &fx.scope.tenant_id.0,
                &fx.scope.workspace_id.0,
                &fx.scope.doc_id.0,
            ],
        )
        .unwrap();
        tx.execute(
            "DELETE FROM drive_items WHERE tenant_id = $1 AND workspace_id = $2 AND item_id = $3",
            &[
                &fx.scope.tenant_id.0,
                &fx.scope.workspace_id.0,
                &fx.scope.doc_id.0,
            ],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    // Idle reader MUST be cut off on the 1 s recheck with ERROR(Denied) + Close!
    let tick_out = sock.on_tick(1_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(tick_out.contains(&WsMessage::Close));
    assert!(sock.is_closed());
    assert!(room.subscriber(viewer.session_id).is_none());
    assert!(tick_out
        .iter()
        .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
            maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
            Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Denied
        ))));

    // Reconnect fails closed with Denied.
    let reconn = room.handle_hello(
        viewer,
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: PeerId(114),
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(reconn
        .iter()
        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Error(e)) if e.code == WireErrorCode::Denied)));
}

#[test]
fn c14_full_checkpoint_publication_requires_unexpired_lease_even_when_fence_matches() {
    let (sc, _key, wal, _blobs, mut room) = create_room_world(140);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 141);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: sc.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(0x1401),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    assert!(matches!(
        room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Case A: Wrong lease_owner with matching writer_fence and unexpired lease -> MUST reject LeaseLost!
    let mut prepared = room.prepare_full_compaction().unwrap();
    prepared.lease_owner = Uuid::from_u128(0xDEAD_1401);
    let wrong_owner_res = maktab_server::collab::publish_prepared_full_snapshot(
        &wal,
        &_blobs,
        &_key,
        &OsRandom,
        prepared,
        CompactionConfig::default(),
    );
    assert_eq!(
        wrong_owner_res.err(),
        Some(WireErrorCode::LeaseLost),
        "C14: wrong lease_owner MUST fail full checkpoint publication even when writer_fence matches"
    );

    // Case B: Expire lease WITHOUT bumping writer_fence (no new owner acquired lease yet)!
    wal.advance_clock_ms(20_000);
    let res = room.compact_full(&OsRandom, CompactionConfig::default());
    assert_eq!(
        res.err(),
        Some(WireErrorCode::LeaseLost),
        "C14: full checkpoint publication MUST reject expired lease even when writer_fence still matches"
    );
}

#[test]
fn c15_fallback_compaction_preserves_last_verified_checkpoint_not_corrupt_one() {
    let (sc, key, wal, blobs, mut room) = create_room_world(150);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(sc, 1, 151);
    let _ = room.handle_hello(
        s1.clone(),
        0,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: s1.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x77; 32]),
        },
        caps,
    )
    .unwrap();
    let mut commit_meta = |room: &mut RoomActor<_, _, _>, i: u64| {
        let b = eng
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: s1.actor_id,
                    peer: s1.bound_peer,
                    action_group: Uuid::from_u128(0x1500 + u128::from(i)),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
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
        .unwrap();
        assert!(matches!(
            room.handle_client_offer(s1.session_id, &o, &b.raw, i, &OsRandom)
                .first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == i
        ));
    };

    // Edit 1 + compact -> cp1 (verified). Edit 2 + compact -> cp2 (will corrupt!).
    commit_meta(&mut room, 1);
    let cp1 = room
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;
    commit_meta(&mut room, 2);
    let cp2 = room
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;
    commit_meta(&mut room, 3);

    // Corrupt cp2 blob, reopen room via fallback to cp1!
    blobs.corrupt_blob(&cp2.blob_handle);
    drop(room);
    wal.advance_clock_ms(20_000);
    let mut recovered = RoomActor::open(
        sc,
        Uuid::from_u128(0x9152),
        wal.clone(),
        blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        key.clone(),
        caps,
    )
    .expect("fallback to cp1 succeeds");
    assert!(recovered.recovered_from_fallback());

    // Run next full compaction -> publishes cp3. Its prev_checkpoint_id MUST be cp1, NOT corrupt cp2!
    let cp3 = recovered
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;
    let stored = wal.load_room(sc).unwrap().unwrap();
    assert_eq!(
        stored.prev_checkpoint_id,
        Some(cp1.checkpoint_id),
        "C15: prev_checkpoint_id after fallback compaction MUST stay verified cp1, not corrupt cp2"
    );

    // Prove fallback STILL works if cp3 is later corrupted too!
    blobs.corrupt_blob(&cp3.blob_handle);
    drop(recovered);
    wal.advance_clock_ms(20_000);
    let recovered2 = RoomActor::open(
        sc,
        Uuid::from_u128(0x9153),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps,
    )
    .expect("C15: fallback from corrupt cp3 to verified cp1 MUST succeed");
    assert_eq!(recovered2.room().head_lsn, 3);
}

#[test]
fn lease_fencing_single_variable_owner_expiry_and_fence_isolation() {
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let make_commit_input = |sc: RoomScope, owner: Uuid, fence: u64, seq: u64| {
        let mut eng = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(201),
                manifest: Digest([0x77; 32]),
            },
            caps,
        )
        .unwrap();
        let b = eng
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: ActorId(Uuid::from_u128(0xA201)),
                    peer: PeerId(201),
                    action_group: Uuid::from_u128(0x2000 + u128::from(seq)),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: format!("k{seq}"),
                    value: Some(String::from("v")),
                },
            )
            .unwrap();
        maktab_server::collab::WalCommitInput {
            scope: sc,
            lease_owner: owner,
            expected_fence: fence,
            expected_head_lsn: 0,
            expected_epoch: 1,
            expected_acl_generation: 1,
            expected_restore_generation: Uuid::nil(),
            expected_policy_rev: 1,
            op_id: b.op_id,
            actor_id: ActorId(Uuid::from_u128(0xA201)),
            auth_session: AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_A201)),
            peer: b.peer,
            peer_counter: seq,
            peer_clock: 1,
            allows_equal_clock_delete: false,
            base_vector: b.base.vector,
            base_frontier: b.base.frontier,
            intent_json: serde_json::to_vec(&b.intent).unwrap(),
            raw_sha256: Digest(maktab_crypto::sha256(&b.raw)),
            request_hash: Digest([seq as u8; 32]),
            ack_vector: Vec::new(),
            outbox_event_id: Uuid::from_u128(0xE200 + u128::from(seq)),
            outbox_payload: b"{}".to_vec(),
            raw: b.raw,
        }
    };

    // Case 1: Vary ONLY lease_owner (fence matches, lease NOT expired) -> MUST reject LeaseLost!
    {
        let (sc, key, wal, _blobs, room) = create_room_world(161);
        let fence = room.lease().writer_fence;
        let wrong_owner = Uuid::from_u128(0xDEAD_0001);
        assert_ne!(wrong_owner, room.lease().owner);
        let err = wal
            .commit_change_atomic(
                make_commit_input(sc, wrong_owner, fence, 1),
                &key,
                &OsRandom,
            )
            .unwrap_err();
        assert_eq!(err, WireErrorCode::LeaseLost, "wrong owner alone must fail");
    }

    // Case 2: Vary ONLY lease expiry (owner matches, fence matches, clock past TTL) -> MUST reject LeaseLost!
    {
        let (sc, key, wal, _blobs, room) = create_room_world(162);
        let owner = room.lease().owner;
        let fence = room.lease().writer_fence;
        wal.advance_clock_ms(20_000);
        let err = wal
            .commit_change_atomic(make_commit_input(sc, owner, fence, 2), &key, &OsRandom)
            .unwrap_err();
        assert_eq!(
            err,
            WireErrorCode::LeaseLost,
            "expired lease alone must fail"
        );
    }

    // Case 3: Vary ONLY writer_fence (owner matches, lease NOT expired, stale fence) -> MUST reject LeaseLost!
    {
        let (sc, key, wal, _blobs, room) = create_room_world(163);
        let owner = room.lease().owner;
        let stale_fence = room.lease().writer_fence.saturating_sub(1);
        let err = wal
            .commit_change_atomic(
                make_commit_input(sc, owner, stale_fence, 3),
                &key,
                &OsRandom,
            )
            .unwrap_err();
        assert_eq!(err, WireErrorCode::LeaseLost, "stale fence alone must fail");
    }

    // Case 4: Two changes together, the second one not on top of the first -> NEITHER is written!
    {
        let (sc, key, wal, _blobs, room) = create_room_world(164);
        let lease = room.lease();
        let inputs: Vec<_> = [4, 5]
            .map(|seq| make_commit_input(sc, lease.owner, lease.writer_fence, seq))
            .into();
        let first = inputs[0].clone();
        let err = wal
            .commit_changes_atomic(inputs, &key, &OsRandom)
            .unwrap_err();
        assert_eq!(err, WireErrorCode::NeedBase);
        assert_eq!(wal.load_room(sc).unwrap().unwrap().head_lsn, 0);
        assert_eq!(wal.lookup_receipt(sc, first.op_id).unwrap(), None);
        // Nothing of the first one is left that would refuse it now.
        let done = wal.commit_change_atomic(first, &key, &OsRandom).unwrap();
        assert_eq!(done.lsn, 1);
    }
}

#[test]
fn postgres_c8_overlapping_peer_clock_under_fresh_op_id_rejected() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_c8", 220) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9220), fx.key.clone())
        .unwrap();
    let ed = fx.session(1, 120);
    let _ = room.handle_hello(
        ed.clone(),
        1,
        &HelloPayload {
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
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: ed.actor_id,
                peer: ed.bound_peer,
                action_group: Uuid::from_u128(0xC801),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    assert!(matches!(
        room.handle_client_offer(ed.session_id, &o1, &b1.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Resubmit identical Loro raw bytes with fresh op_id & higher counter -> rejected!
    let mut o_dup = o1.clone();
    o_dup.op_id = maktab_protocol::OperationId(Uuid::from_u128(0xC802));
    o_dup.peer_counter = Some(2);
    let r_dup = room.handle_client_offer(ed.session_id, &o_dup, &b1.raw, 2, &OsRandom);
    assert!(
        matches!(
            r_dup.first(),
            Some(RoomOutbound::Control(FrameBody::Error(_)))
        ),
        "Postgres C8: overlapping clock replay under fresh op_id MUST be rejected, got {r_dup:?}"
    );

    // Also test direct PostgresRoomWalStore::commit_change_atomic enforcing strict last_clock < new_clock!
    let wal = PostgresRoomWalStore::new(Client::connect(&fx.collab_url, NoTls).unwrap());
    let hwm = wal.load_peer_hwm(fx.scope, ed.bound_peer).unwrap();
    let direct_err = wal
        .commit_change_atomic(
            maktab_server::collab::WalCommitInput {
                scope: fx.scope,
                lease_owner: room.lease().owner,
                expected_fence: room.lease().writer_fence,
                expected_head_lsn: 1,
                expected_epoch: 1,
                expected_acl_generation: 1,
                expected_restore_generation: Uuid::nil(),
                expected_policy_rev: 1,
                op_id: maktab_protocol::OperationId(Uuid::from_u128(0xC803)),
                actor_id: ed.actor_id,
                auth_session: AuthSessionRef::WebSession(fx.web_session_id),
                peer: ed.bound_peer,
                peer_counter: hwm.last_counter + 1,
                peer_clock: hwm.last_clock, // NOT strictly advancing!
                allows_equal_clock_delete: false,
                base_vector: b1.base.vector,
                base_frontier: b1.base.frontier,
                intent_json: b"{}".to_vec(),
                raw: b1.raw.clone(),
                raw_sha256: Digest(maktab_crypto::sha256(&b1.raw)),
                request_hash: Digest([0x88; 32]),
                ack_vector: Vec::new(),
                outbox_event_id: Uuid::from_u128(0xC8E3),
                outbox_payload: b"{}".to_vec(),
            },
            &fx.key,
            &OsRandom,
        )
        .unwrap_err();
    assert_eq!(
        direct_err,
        WireErrorCode::DuplicateConflict,
        "Postgres C8: commit_change_atomic MUST reject non-advancing peer_clock"
    );

    let mut admin = fx.admin_db();
    let wal_count: i64 = admin
        .query_one(
            "SELECT count(*) FROM collab_changes WHERE doc_id = $1",
            &[&fx.scope.doc_id.0],
        )
        .unwrap()
        .get(0);
    assert_eq!(wal_count, 1);
}

#[test]
fn postgres_c14_full_checkpoint_publication_enforces_lease_owner_and_db_clock_expiry() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_c14", 221) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9221), fx.key.clone())
        .unwrap();
    let ed = fx.session(1, 121);
    let _ = room.handle_hello(
        ed.clone(),
        1,
        &HelloPayload {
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
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: ed.actor_id,
                peer: ed.bound_peer,
                action_group: Uuid::from_u128(0xC141),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("k1"),
                value: Some(String::from("v1")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    assert!(matches!(
        room.handle_client_offer(ed.session_id, &o1, &b1.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Expire `lease_until` in Postgres WITHOUT changing `writer_fence`!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms SET lease_until = now() - interval '10 seconds' WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
    }
    let exp_res = room.compact_full(&OsRandom, CompactionConfig::default());
    assert_eq!(
        exp_res.err(),
        Some(WireErrorCode::LeaseLost),
        "Postgres C14: expired lease_until MUST block full checkpoint publication even when writer_fence matches"
    );

    // Restore lease_until, but change ONLY `lease_owner` in Postgres while keeping `writer_fence` identical!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms \
                    SET lease_owner = $2, lease_until = now() + interval '60 seconds' \
                  WHERE doc_id = $1",
                &[&fx.scope.doc_id.0, &Uuid::from_u128(0xDEAD_C140)],
            )
            .unwrap();
    }
    let owner_res = room.compact_full(&OsRandom, CompactionConfig::default());
    assert_eq!(
        owner_res.err(),
        Some(WireErrorCode::LeaseLost),
        "Postgres C14: wrong lease_owner MUST block full checkpoint publication even when writer_fence matches"
    );
}

#[test]
fn postgres_c15_fallback_compaction_retains_verified_prev_checkpoint() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_c15", 222) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9222), fx.key.clone())
        .unwrap();
    let ed = fx.session(1, 122);
    let _ = room.handle_hello(
        ed.clone(),
        1,
        &HelloPayload {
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
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let mut commit = |room: &mut RoomActor<_, _, _>, i: u64| {
        let b = eng
            .transact(
                LocalOrigin {
                    doc_id: fx.scope.doc_id,
                    account_id: ed.actor_id,
                    peer: ed.bound_peer,
                    action_group: Uuid::from_u128(0xC150 + u128::from(i)),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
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
        assert!(matches!(
            room.handle_client_offer(ed.session_id, &o, &b.raw, i, &OsRandom)
                .first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == i
        ));
    };

    commit(&mut room, 1);
    let cp1 = room
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;
    commit(&mut room, 2);
    let cp2 = room
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;
    commit(&mut room, 3);

    // Corrupt cp2, expire lease, reopen via fallback to cp1, then run next full compaction -> cp3!
    fx.blobs.corrupt_blob(&cp2.blob_handle);
    drop(room);
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms SET lease_until = now() - interval '10 seconds' WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
    }
    let mut recovered = fx
        .open_room(Uuid::from_u128(0x9223), fx.key.clone())
        .expect("Postgres fallback to cp1 succeeds");
    assert!(recovered.recovered_from_fallback());

    let cp3 = recovered
        .compact_full(&OsRandom, CompactionConfig::default())
        .unwrap()
        .checkpoint;

    let mut admin = fx.admin_db();
    let prev_id: Option<Uuid> = admin
        .query_one(
            "SELECT prev_checkpoint_id FROM collab_rooms WHERE doc_id = $1",
            &[&fx.scope.doc_id.0],
        )
        .unwrap()
        .get(0);
    assert_eq!(
        prev_id,
        Some(cp1.checkpoint_id),
        "Postgres C15: prev_checkpoint_id MUST remain verified cp1, NOT corrupt cp2"
    );

    // Corrupt cp3 too -> reopen MUST still recover via verified cp1!
    fx.blobs.corrupt_blob(&cp3.blob_handle);
    drop(recovered);
    admin
        .execute(
            "UPDATE collab_rooms SET lease_until = now() - interval '10 seconds' WHERE doc_id = $1",
            &[&fx.scope.doc_id.0],
        )
        .unwrap();
    let recovered2 = fx
        .open_room(Uuid::from_u128(0x9224), fx.key.clone())
        .expect("Postgres C15: fallback from corrupt cp3 to verified cp1 MUST succeed");
    assert_eq!(recovered2.room().head_lsn, 3);
}

#[test]
fn postgres_a1_active_web_editor_renews_idle_caps_at_absolute_and_cuts_off_idle_and_logout() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_a1", 231) else {
        return;
    };
    // Actor 1 (fx.actor_id): active web editor with 120 s idle window, 300 s absolute cap.
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE web_sessions \
                    SET idle_until = pg_catalog.clock_timestamp() + interval '120 seconds', \
                        absolute_until = pg_catalog.clock_timestamp() + interval '300 seconds' \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &fx.web_session_id],
            )
            .unwrap();
    }
    // Actor 2: idle editor whose idle_until will expire (must emit SessionExpired, retryable).
    let idle_actor = Uuid::from_u128(0xAA00_2312);
    let idle_sid = fx.seed_web_actor(idle_actor, "member", None, 600, 3_600);
    // Actor 3: logged-out editor (must emit Revoked, non-retryable).
    let logout_actor = Uuid::from_u128(0xAA00_2313);
    let logout_sid = fx.seed_web_actor(logout_actor, "member", None, 600, 3_600);

    let mut room = fx
        .open_room(Uuid::from_u128(0x9231), fx.key.clone())
        .unwrap();
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let s_active = fx.session(1, 131);
    let s_idle = make_actor_session_with_auth(
        fx.scope,
        2,
        ActorId(idle_actor),
        132,
        AuthSessionRef::WebSession(idle_sid),
    );
    let s_logout = make_actor_session_with_auth(
        fx.scope,
        3,
        ActorId(logout_actor),
        133,
        AuthSessionRef::WebSession(logout_sid),
    );
    let mut sock_active = CollabSocketSession::new(s_active.clone(), 1_000);
    let mut sock_idle = CollabSocketSession::new(s_idle.clone(), 1_000);
    let mut sock_logout = CollabSocketSession::new(s_logout.clone(), 1_000);

    for (sock, peer) in [
        (&mut sock_active, PeerId(131)),
        (&mut sock_idle, PeerId(132)),
        (&mut sock_logout, PeerId(133)),
    ] {
        let h = encode_frame(
            fx.scope.doc_id,
            1,
            1,
            &FrameBody::Hello(HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer,
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            }),
        )
        .unwrap();
        let w = sock.on_message(WsMessage::Binary(h), 1_000, &mut room, &OsRandom);
        assert!(w
            .iter()
            .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Welcome(_))
            ))));
    }

    // 1. Active editor commits an edit -> collab_touch_web_session MUST extend idle_until
    //    up to absolute_until (never past absolute_until!).
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(131),
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: s_active.actor_id,
                peer: PeerId(131),
                action_group: Uuid::from_u128(0xA1E1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("touch"),
                value: Some(String::from("renew")),
            },
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let r1 = room.handle_client_offer_at(s_active.session_id, &o1, &b1.raw, 1, 70_000, &OsRandom);
    assert!(matches!(
        r1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Verify in Postgres that idle_until was extended AND capped at absolute_until!
    {
        let mut admin = fx.admin_db();
        let row = admin
            .query_one(
                "SELECT idle_until = absolute_until, idle_until > pg_catalog.clock_timestamp() + interval '200 seconds' \
                   FROM web_sessions WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &fx.web_session_id],
            )
            .unwrap();
        let capped_at_abs: bool = row.get(0);
        let extended_past_initial: bool = row.get(1);
        assert!(
            capped_at_abs && extended_past_initial,
            "Postgres A1: collab_touch_web_session must extend idle_until and cap at absolute_until"
        );
    }

    // 2. Idle timeout on `idle_sid` -> 1 s tick closes `sock_idle` with retryable SessionExpired,
    //    AND collab_touch_web_session MUST NOT revive an expired session!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE web_sessions \
                    SET idle_until = pg_catalog.clock_timestamp() - interval '2 seconds' \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &idle_sid],
            )
            .unwrap();
    }
    let touch_expired = room
        .wal()
        .touch_web_session(fx.scope, ActorId(idle_actor), idle_sid)
        .unwrap();
    assert!(
        touch_expired.is_none(),
        "Postgres A1: collab_touch_web_session must NOT revive an expired web session"
    );

    // 2b. While `auth_restore_pending()` is true, `collab_touch_web_session` MUST do nothing
    //     so a restored old session can never be kept alive across the identity restore fence!
    {
        let fenced_actor = Uuid::from_u128(0xAA00_2314);
        let fenced_sid = fx.seed_web_actor(fenced_actor, "member", None, 120, 3_600);
        let before_idle: i64 = {
            let mut admin = fx.admin_db();
            admin
                .execute(
                    "UPDATE auth_restore_state SET reconcile_pending = true",
                    &[],
                )
                .unwrap();
            admin
                .query_one(
                    "SELECT floor(extract(epoch FROM idle_until) * 1000)::bigint \
                       FROM web_sessions WHERE tenant_id = $1 AND session_id = $2",
                    &[&fx.scope.tenant_id.0, &fenced_sid],
                )
                .unwrap()
                .get(0)
        };
        let touch_fenced = room
            .wal()
            .touch_web_session(fx.scope, ActorId(fenced_actor), fenced_sid)
            .unwrap();
        assert!(
            touch_fenced.is_none(),
            "Postgres A1(c): collab_touch_web_session must return NULL while auth_restore_pending() is true"
        );
        let after_idle: i64 = {
            let mut admin = fx.admin_db();
            let v = admin
                .query_one(
                    "SELECT floor(extract(epoch FROM idle_until) * 1000)::bigint \
                       FROM web_sessions WHERE tenant_id = $1 AND session_id = $2",
                    &[&fx.scope.tenant_id.0, &fenced_sid],
                )
                .unwrap()
                .get(0);
            admin
                .execute(
                    "UPDATE auth_restore_state SET reconcile_pending = false",
                    &[],
                )
                .unwrap();
            v
        };
        assert_eq!(
            after_idle, before_idle,
            "Postgres A1(c): web_sessions.idle_until must remain unchanged while auth_restore_pending() is true"
        );
    }

    // 3. Logout on `logout_sid` -> 1 s tick closes `sock_logout` with non-retryable Revoked!
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE web_sessions SET revoked_at = pg_catalog.clock_timestamp() \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &logout_sid],
            )
            .unwrap();
    }
    let idle_tick = sock_idle.on_tick(70_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(idle_tick.contains(&WsMessage::Close) && sock_idle.is_closed());
    assert!(
        idle_tick
            .iter()
            .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::SessionExpired && e.retryable
            ))),
        "Postgres A1: idle timeout must emit retryable SessionExpired, got {idle_tick:?}"
    );
    let logout_tick = sock_logout.on_tick(70_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(logout_tick.contains(&WsMessage::Close) && sock_logout.is_closed());
    assert!(
        logout_tick
            .iter()
            .any(|m| matches!(m, WsMessage::Binary(b) if matches!(
                maktab_protocol::collab::decode_frame(b, Some(fx.scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Revoked && !e.retryable
            ))),
        "Postgres A1: logout must emit non-retryable Revoked, got {logout_tick:?}"
    );
    assert!(
        !sock_active.is_closed() && room.subscriber(s_active.session_id).is_some(),
        "Postgres A1: active editor must remain connected"
    );
}

#[test]
fn postgres_a4_batched_50_subscriber_recheck_detects_expiry_and_logout_in_one_query() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_a4", 232) else {
        return;
    };
    let mut room = fx
        .open_room(Uuid::from_u128(0x9232), fx.key.clone())
        .unwrap();

    let mut sessions = Vec::with_capacity(50);
    let mut sids = Vec::with_capacity(50);
    for i in 1u128..=50 {
        let actor = Uuid::from_u128(0xAA40_0000 + i);
        let sid = fx.seed_web_actor(actor, "member", None, 1_800, 14_400);
        let s = make_actor_session_with_auth(
            fx.scope,
            i,
            ActorId(actor),
            300 + i as u64,
            AuthSessionRef::WebSession(sid),
        );
        let h = room.handle_hello(
            s.clone(),
            0,
            &HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer: s.bound_peer,
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            },
        );
        assert!(h
            .iter()
            .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_)))));
        sessions.push(s);
        sids.push(sid);
    }

    // Expire subscriber #17 (index 16) and revoke subscriber #42 (index 41).
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE web_sessions \
                    SET idle_until = pg_catalog.clock_timestamp() - interval '1 second' \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &sids[16]],
            )
            .unwrap();
        admin
            .execute(
                "UPDATE web_sessions SET revoked_at = pg_catalog.clock_timestamp() \
                  WHERE tenant_id = $1 AND session_id = $2",
                &[&fx.scope.tenant_id.0, &sids[41]],
            )
            .unwrap();
    }

    // Single batched tick_access_recheck verifies all 50 subscribers via collab_actors_access_state!
    let closed = room.tick_access_recheck(20_000).unwrap();
    assert_eq!(closed, 2, "Postgres A4: exactly #17 and #42 must be closed");
    let q16 = room.drain_subscriber(sessions[16].session_id);
    assert!(
        q16.iter().any(|m| matches!(
            m,
            RoomOutbound::Control(FrameBody::Error(e))
                if e.code == WireErrorCode::SessionExpired && e.retryable
        )) && q16.iter().any(|m| matches!(
            m,
            RoomOutbound::Close {
                code: WireErrorCode::SessionExpired,
                ..
            }
        )),
        "Postgres A4: expired #17 must receive retryable SessionExpired + Close, got {q16:?}"
    );
    let q41 = room.drain_subscriber(sessions[41].session_id);
    assert!(
        q41.iter().any(|m| matches!(
            m,
            RoomOutbound::Control(FrameBody::Error(e))
                if e.code == WireErrorCode::Revoked && !e.retryable
        )) && q41.iter().any(|m| matches!(
            m,
            RoomOutbound::Close {
                code: WireErrorCode::Revoked,
                ..
            }
        )),
        "Postgres A4: logged-out #42 must receive non-retryable Revoked + Close, got {q41:?}"
    );
    assert!(room.drain_subscriber(sessions[0].session_id).is_empty());
    assert!(room.drain_subscriber(sessions[49].session_id).is_empty());

    // Verify missing auth session fails closed in Postgres (A3)!
    assert_eq!(
        room.wal()
            .check_actor_access(
                fx.scope,
                sessions[0].actor_id,
                AuthSessionRef::TestUnchecked
            )
            .err(),
        Some(WireErrorCode::Denied),
        "Postgres A3: missing auth_session must fail closed"
    );
}

#[test]
fn postgres_b1_yrs_deletion_only_commit_and_exact_replay_rejection() {
    let Some(fx) = PgCollabFixture::create("maktab_s05_02_b1_yrs", 233) else {
        return;
    };
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    };
    // Switch room to YrsV1 with a fresh Yrs genesis checkpoint.
    let mut eng = open_engine(
        EngineConfig {
            doc_id: fx.scope.doc_id,
            codec: Codec::YrsV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(133),
            manifest: fx.manifest_digest,
        },
        caps,
    )
    .unwrap();
    let gen_cp = eng.checkpoint(Cut::Full).unwrap();
    let cp_id = Uuid::from_u128(0x8833);
    let cp_rec = upload_and_verify_checkpoint(
        &fx.blobs,
        &fx.key,
        &OsRandom,
        fx.scope,
        cp_id,
        0,
        &gen_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    {
        let mut admin = fx.admin_db();
        admin
            .execute(
                "UPDATE collab_rooms SET checkpoint_id = NULL, prev_checkpoint_id = NULL WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
        admin
            .execute(
                "DELETE FROM collab_checkpoints WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
        admin
            .execute(
                "DELETE FROM collab_rooms WHERE doc_id = $1",
                &[&fx.scope.doc_id.0],
            )
            .unwrap();
    }
    fx.collab_wal()
        .create_room(
            RoomRow {
                scope: fx.scope,
                codec: Codec::YrsV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_id),
                prev_checkpoint_id: None,
                manifest_digest: fx.manifest_digest,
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
        fx.scope,
        Uuid::from_u128(0x9233),
        fx.collab_wal(),
        fx.blobs.clone(),
        TestRoomPolicyGuard::permissive(),
        fx.key.clone(),
        caps,
    )
    .unwrap();
    let ed = fx.session(1, 133);
    let _ = room.handle_hello(
        ed.clone(),
        0,
        &HelloPayload {
            codec: Codec::YrsV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: ed.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );

    let p1 = maktab_protocol::collab::EntityId(Uuid::from_u128(0xEB33));
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: ed.actor_id,
                peer: ed.bound_peer,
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
            ]),
        )
        .unwrap();
    let o1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    assert!(matches!(
        room.handle_client_offer(ed.session_id, &o1, &b1.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Deletion-only Yrs edit -> MUST commit in Postgres at LSN 2!
    let b_del = eng
        .transact(
            LocalOrigin {
                doc_id: fx.scope.doc_id,
                account_id: ed.actor_id,
                peer: ed.bound_peer,
                action_group: Uuid::from_u128(2),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::TextDelete {
                target: p1,
                pos: 5,
                len: 5,
            },
        )
        .unwrap();
    let o_del = OfferMetadata::from_parts(
        b_del.op_id,
        b_del.peer,
        b_del.base.clone(),
        serde_json::to_vec(&b_del.intent).unwrap(),
        b_del.raw.len(),
        Digest(maktab_crypto::sha256(&b_del.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r_del = room.handle_client_offer(ed.session_id, &o_del, &b_del.raw, 2, &OsRandom);
    assert!(
        matches!(r_del.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2),
        "Postgres B1: Yrs deletion-only edit MUST commit at LSN 2, got {r_del:?}"
    );

    // Exact replay of the deletion bytes under fresh op_id -> DuplicateConflict!
    let mut o_rep = o_del.clone();
    o_rep.op_id = maktab_protocol::OperationId(Uuid::from_u128(0xB133_9999));
    o_rep.peer_counter = Some(3);
    let r_rep = room.handle_client_offer(ed.session_id, &o_rep, &b_del.raw, 3, &OsRandom);
    assert!(
        matches!(
            r_rep.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e)))
                if e.code == WireErrorCode::DuplicateConflict
        ),
        "Postgres B1: exact replay of Yrs deletion MUST fail DuplicateConflict, got {r_rep:?}"
    );
}

#[test]
fn stop_sharing_closes_both_open_editor_sockets_before_another_edit() {
    use maktab_server::drive::sharing::Editors;
    let (sc, _, _, _, mut room) = create_room_world(607);
    let mut sockets = [2, 3].map(|id| {
        let session = make_session(sc, id, id as u64);
        let hello = encode_frame(
            sc.doc_id,
            1,
            1,
            &FrameBody::Hello(HelloPayload {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                peer: session.bound_peer,
                vector: vec![],
                frontier: vec![],
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            }),
        )
        .unwrap();
        let mut socket = CollabSocketSession::new(session, 1000);
        let reply = socket.on_message(WsMessage::Binary(hello), 1000, &mut room, &OsRandom);
        assert!(!reply.is_empty() && !socket.is_closed());
        socket
    });
    assert_eq!(room.subscriber_count(), 2);
    room.revoke(sc, 2, Uuid::nil());
    for sock in &mut sockets {
        let queued = sock.flush_room_queue(&mut room);
        assert!(matches!(queued.last(), Some(WsMessage::Close)));
        assert!(sock.is_closed());
    }
    assert_eq!(room.subscriber_count(), 0);
}
