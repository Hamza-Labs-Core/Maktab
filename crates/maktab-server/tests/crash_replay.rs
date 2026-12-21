//! S05-02 chaos crash replay, lease fencing, compaction fallback, shallow epoch
//! transition, and PostgreSQL 16 WAL integration tests.

#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_crypto::{CryptoError, OsRandom, SecureRandom};
use maktab_protocol::collab::{
    ActionSource, Codec, Cut, Digest, EntityId, FrameBody, HelloPayload, Intent, LocalOrigin,
    OfferMetadata, PeerId, PresencePayload, WireErrorCode, COLLAB_SCHEMA_VERSION,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    serve_authenticated_checkpoint_download, upload_and_verify_checkpoint, AuthenticatedSession,
    CheckpointCutKind, CheckpointDownloadRequest, CompactionConfig, InMemoryCheckpointBlobStore,
    InMemoryRoomWalStore, PostgresRoomWalStore, RoomActor, RoomCipherKey, RoomOutbound, RoomRow,
    RoomScope, RoomWalStore, TestRoomPolicyGuard, WalFault,
};
use maktab_server::db::{COLLAB_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, SET_COLLAB_ROLE_SQL};
use maktab_server::MIGRATIONS;
use postgres::{Client, NoTls};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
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
    RoomCipherKey {
        region,
        dek_id: KeyId(Uuid::from_u128(0xD502)),
        dek: [0xA5u8; 32],
    }
}

fn make_session(scope: RoomScope, id: u128, peer: u64) -> AuthenticatedSession {
    AuthenticatedSession {
        session_id: Uuid::from_u128(0x6000 + id),
        scope,
        request_region: scope.region,
        actor_id: ActorId(Uuid::from_u128(0x7000 + id)),
        role: DocumentRole::Editor,
        bound_peer: PeerId(peer),
        acl_generation: 1,
        restore_generation: Uuid::nil(),
        tile_only: false,
        revoked: false,
    }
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
        new_room.replayed_outbox_events().len(),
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

    // Stale old room actor attempts to commit batch2 -> MUST fail with LeaseLost!
    let batch2 = client_eng
        .transact(
            origin,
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
    let stale_res = room.handle_client_offer(s1.session_id, &offer2, &batch2.raw, 2, &OsRandom);
    assert!(matches!(
        stale_res.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e)))
            if matches!(e.code, WireErrorCode::LeaseLost | WireErrorCode::NeedBase)
    ));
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
    static SETUP: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = SETUP
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(base_url) = base_database_url() else {
        return;
    };

    let db_name = "maktab_s05_02_wal";
    let mut admin = Client::connect(&base_url, NoTls).expect("connect admin");
    admin
        .batch_execute(&format!("DROP DATABASE IF EXISTS {db_name} WITH (FORCE)"))
        .unwrap();
    admin
        .batch_execute(&format!("CREATE DATABASE {db_name}"))
        .unwrap();
    let db_url = with_db_name(&base_url, db_name);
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
             ALTER ROLE {LOGIN_ROLE} NOINHERIT NOSUPERUSER NOBYPASSRLS PASSWORD '{pw}'; \
             GRANT {COLLAB_SERVICE_ROLE} TO {LOGIN_ROLE} WITH INHERIT FALSE, SET TRUE; \
             GRANT CONNECT ON DATABASE {db_name} TO {LOGIN_ROLE}; \
             GRANT USAGE ON SCHEMA public TO {COLLAB_SERVICE_ROLE};",
            pw = login_pass()
        ))
        .unwrap();

    let sc = scope(99);
    let actor_id = Uuid::from_u128(0xAA99);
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
            "INSERT INTO workspaces (tenant_id, workspace_id, home_region, quota_bytes) \
             VALUES ($1, $2, 'me-ksa', 1073741824)",
            &[&sc.tenant_id.0, &sc.workspace_id.0],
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
        let src_blob_id = Uuid::from_u128(0x4499);
        tx.execute(
            "INSERT INTO collab_sources (tenant_id, workspace_id, blob_id, native_kind, sha256, byte_len, storage_key, source_item_id, source_version_seq, source_upload_id, source_final_ref) \
             VALUES ($1, $2, $3, 'docx', $4, 128, 't/1/w/2/b/3', $5, 1, $6, $7)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &src_blob_id, &final_ref.as_slice(), &sc.doc_id.0, &upload_id, &final_ref.as_slice()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO collab_manifests (tenant_id, workspace_id, doc_id, manifest_digest, source_blob_id, manifest_ver, baseline_digest, manifest_json) \
             VALUES ($1, $2, $3, $4, $5, 1, $4, '{}'::jsonb)",
            &[&sc.tenant_id.0, &sc.workspace_id.0, &sc.doc_id.0, &manifest_digest.0.as_slice(), &src_blob_id],
        )
        .unwrap();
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
    let s1 = make_session(sc, 1, 25);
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

    // Full compaction in Postgres prunes covered hot WAL rows while preserving receipts!
    let comp = room
        .compact_full(
            &OsRandom,
            CompactionConfig {
                batch_threshold: 1,
                tail_bytes_threshold: 1,
                prune_covered_hot_rows: true,
            },
        )
        .expect("postgres full compaction");
    assert_eq!(comp.pruned_rows, 1);
    assert!(room.wal().lookup_receipt(sc, b1.op_id).unwrap().is_some());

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
