//! S05-02 room convergence, foreign client ID attacks, access/restore-fence cutoff,
//! security policy denials, WAL encryption, and telemetry redaction tests.

#![cfg(not(target_arch = "wasm32"))]

use loro::{ExportMode, LoroDoc};
use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_crypto::{CryptoError, OsRandom, SecureRandom};
use maktab_protocol::collab::{
    decode_frame, encode_frame, ActionSource, Codec, Cut, Digest, EntityId, FrameBody,
    HelloPayload, Intent, LocalOrigin, OfferMetadata, PeerId, PingPongPayload, PresencePayload,
    WireErrorCode, COLLAB_SCHEMA_VERSION, COLLAB_SUBPROTOCOL,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, OperationId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    upload_and_verify_checkpoint, validate_ws_upgrade, validate_ws_upgrade_at, AuthSessionRef,
    AuthenticatedSession, CheckpointCutKind, CollabSocketSession, CompactionConfig,
    InMemoryCheckpointBlobStore, InMemoryRoomWalStore, RoomActor, RoomCipherKey, RoomOutbound,
    RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard, UpgradeAuth, WalFault, WsMessage,
    WsUpgradeRequest, ACCESS_RECHECK_INTERVAL_MS, SESSION_TOUCH_THROTTLE_MS,
};
use std::collections::BTreeMap;
use uuid::Uuid;

struct DetRng(std::sync::atomic::AtomicU8);
impl SecureRandom for DetRng {
    fn generate(&self, len: usize) -> Result<Vec<u8>, CryptoError> {
        let base = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok((0..len)
            .map(|i| {
                base.wrapping_add((i as u8).wrapping_mul(17))
                    .wrapping_add(3)
            })
            .collect())
    }
}

fn test_scope(seed: u128) -> RoomScope {
    RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x1000 + seed)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2000 + seed)),
        doc_id: DocumentId(Uuid::from_u128(0x3000 + seed)),
        region: HomeRegion::MeKsa,
    }
}

fn test_key(region: HomeRegion) -> RoomCipherKey {
    RoomCipherKey::new(region, KeyId(Uuid::from_u128(0xD001)), [0x5Au8; 32])
}

fn setup_room(
    seed: u128,
    codec: Codec,
    policy: TestRoomPolicyGuard,
) -> (
    RoomScope,
    RoomCipherKey,
    InMemoryRoomWalStore,
    RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>,
) {
    let scope = test_scope(seed);
    let key = test_key(scope.region);
    let rng = DetRng(std::sync::atomic::AtomicU8::new(1));
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    };
    let manifest = Digest([0x44; 32]);
    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest,
        },
        caps,
    )
    .expect("genesis engine");
    let genesis_cp = eng.checkpoint(Cut::Full).expect("genesis cp");

    let blobs = InMemoryCheckpointBlobStore::new();
    let cp_id = Uuid::from_u128(0x9000 + seed);
    let cp_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &rng,
        scope,
        cp_id,
        0,
        &genesis_cp,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .expect("upload genesis cp");

    let wal = InMemoryRoomWalStore::new(10_000);
    wal.create_room(
        RoomRow {
            scope,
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
            policy_rev: policy.policy_rev,
            writer_fence: 0,
            lease_owner: None,
            lease_until_ms: None,
            restore_fenced: false,
            is_vault: false,
            trashed: false,
        },
        cp_rec,
    )
    .expect("create room");

    let actor = RoomActor::open(
        scope,
        Uuid::from_u128(0xAA01),
        wal.clone(),
        blobs,
        policy,
        key.clone(),
        caps,
    )
    .expect("open room actor");
    (scope, key, wal, actor)
}

fn make_session(
    scope: RoomScope,
    id: u128,
    actor: u128,
    peer: u64,
    role: DocumentRole,
) -> AuthenticatedSession {
    AuthenticatedSession {
        session_id: Uuid::from_u128(0x5000 + id),
        scope,
        request_region: scope.region,
        actor_id: ActorId(Uuid::from_u128(0xA000 + actor)),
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

fn connect_hello(
    room: &mut RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>,
    session: AuthenticatedSession,
    codec: Codec,
    last_lsn: u64,
) -> (CollabSocketSession, Vec<WsMessage>) {
    let mut sock = CollabSocketSession::new(session.clone(), 10_000);
    let hello = encode_frame(
        session.scope.doc_id,
        0,
        1,
        &FrameBody::Hello(HelloPayload {
            codec,
            schema: COLLAB_SCHEMA_VERSION,
            peer: session.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn,
            generation: session.acl_generation,
            capabilities: 1,
        }),
    )
    .unwrap();
    let replies = sock.on_message(WsMessage::Binary(hello), 10_000, room, &OsRandom);
    (sock, replies)
}

/// Minimal lib0 v1 builder for crafting hostile Yrs updates (same technique as S05-01 model).
#[derive(Default)]
struct Lib0(Vec<u8>);
impl Lib0 {
    fn var(mut self, mut n: u64) -> Self {
        while n > 0x7f {
            self.0.push((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        self.0.push(n as u8);
        self
    }
    fn byte(mut self, b: u8) -> Self {
        self.0.push(b);
        self
    }
    fn text(mut self, s: &str) -> Self {
        self = self.var(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    fn section(self, blocks: u64, client: u64, clock: u64) -> Self {
        self.var(blocks).var(client).var(clock)
    }
    fn string_in(self, root: &str, s: &str) -> Self {
        self.byte(4).var(1).text(root).text(s)
    }
    fn gc(self, len: u64) -> Self {
        self.byte(0).var(len)
    }
    fn deletes(mut self, sections: &[(u64, u64, u64)]) -> Vec<u8> {
        self = self.var(sections.len() as u64);
        for &(client, clock, len) in sections {
            self = self.var(client).var(1).var(clock).var(len);
        }
        self.0
    }
}

#[test]
fn three_replicas_converge_with_arabic_bidi_harakat_lost_ack_and_encrypted_wal() {
    let (scope, _key, wal, mut room) =
        setup_room(1, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let s1 = make_session(scope, 1, 1, 10, DocumentRole::Editor);
    let s2 = make_session(scope, 2, 2, 20, DocumentRole::Editor);
    let s3 = make_session(scope, 3, 3, 30, DocumentRole::Editor);
    let _ = connect_hello(&mut room, s1.clone(), Codec::LoroV1, 0);
    let _ = connect_hello(&mut room, s2.clone(), Codec::LoroV1, 0);
    let _ = connect_hello(&mut room, s3.clone(), Codec::LoroV1, 0);

    let new_replica = |peer: u64| {
        open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(peer),
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap()
    };
    let mut r1 = new_replica(10);
    let mut r2 = new_replica(20);
    let mut r3 = new_replica(30);

    let root_entity = EntityId(Uuid::from_u128(0xE001));
    let o1 = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s1.actor_id,
        peer: PeerId(10),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    // Replica 1 creates root paragraph with mixed Arabic/Latin bidi + harakat: "تَقْرِير ٣ A1".
    let b1 = r1
        .transact(
            o1,
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: root_entity,
                    parent: None,
                    index: Some(0),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: root_entity,
                    pos: 0,
                    text: String::from("تَقْرِير ٣ A1"),
                },
            ]),
        )
        .unwrap();

    let offer1 = OfferMetadata::from_parts(
        b1.op_id,
        b1.peer,
        b1.base.clone(),
        serde_json::to_vec(&b1.intent).unwrap(),
        b1.raw.len(),
        Digest(maktab_crypto::sha256(&b1.raw)),
        1,
    )
    .unwrap();
    let ack1 = room.handle_client_offer(s1.session_id, &offer1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        ack1.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Simulate lost ACK: replica 1 replays the IDENTICAL op_id + raw batch.
    // Must return the original ACK (lsn=1) with ZERO extra WAL rows or duplicate receipts.
    let retry_ack = room.handle_client_offer(s1.session_id, &offer1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        retry_ack.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));
    assert_eq!(room.room().head_lsn, 1);
    assert_eq!(wal.receipt_count(scope), 1);

    // Deliver committed LSN 1 to r2 and r3.
    r2.import(&b1.raw).unwrap();
    r3.import(&b1.raw).unwrap();

    // Partition r2 and r3: both make concurrent edits on top of LSN 1!
    let o2 = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s2.actor_id,
        peer: PeerId(20),
        action_group: Uuid::from_u128(2),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let b2 = r2
        .transact(
            o2,
            Intent::TextInsert {
                target: root_entity,
                pos: 0,
                text: String::from("مُلَخَّص "),
            },
        )
        .unwrap();
    let o3 = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s3.actor_id,
        peer: PeerId(30),
        action_group: Uuid::from_u128(3),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let b3 = r3
        .transact(
            o3,
            Intent::TextInsert {
                target: root_entity,
                pos: "تَقْرِير ٣ A1".chars().count() as u32,
                text: String::from(" [نِهَائِي]"),
            },
        )
        .unwrap();

    let offer2 = OfferMetadata::from_parts(
        b2.op_id,
        b2.peer,
        b2.base.clone(),
        serde_json::to_vec(&b2.intent).unwrap(),
        b2.raw.len(),
        Digest(maktab_crypto::sha256(&b2.raw)),
        1,
    )
    .unwrap();
    let offer3 = OfferMetadata::from_parts(
        b3.op_id,
        b3.peer,
        b3.base.clone(),
        serde_json::to_vec(&b3.intent).unwrap(),
        b3.raw.len(),
        Digest(maktab_crypto::sha256(&b3.raw)),
        1,
    )
    .unwrap();

    let res2 = room.handle_client_offer(s2.session_id, &offer2, &b2.raw, 1, &OsRandom);
    let res3 = room.handle_client_offer(s3.session_id, &offer3, &b3.raw, 1, &OsRandom);
    assert!(matches!(
        res2.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));
    assert!(matches!(
        res3.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 3
    ));
    assert_eq!(room.room().head_lsn, 3);
    assert_eq!(wal.receipt_count(scope), 3);

    // Deliver reordered & duplicated pairs to all three replicas.
    r1.import(&b3.raw).unwrap();
    r1.import(&b2.raw).unwrap();
    r1.import(&b2.raw).unwrap(); // duplicate delivery is harmless
    r2.import(&b3.raw).unwrap();
    r3.import(&b2.raw).unwrap();

    let h_room = room.project().unwrap().canonical_digest();
    assert_eq!(r1.project().unwrap().canonical_digest(), h_room);
    assert_eq!(r2.project().unwrap().canonical_digest(), h_room);
    assert_eq!(r3.project().unwrap().canonical_digest(), h_room);
    let final_text = room.project().unwrap().plain_text(root_entity).unwrap();
    assert!(final_text.contains("تَقْرِير ٣ A1"));
    assert!(final_text.contains("مُلَخَّص "));
    assert!(final_text.contains("[نِهَائِي]"));

    // Verify stored WAL bytes are encrypted: ZERO plaintext document text in WAL storage!
    let raw_wal = wal.raw_encrypted_wal_bytes(scope);
    assert!(!raw_wal.is_empty());
    assert!(
        !raw_wal
            .windows("تَقْرِير".len())
            .any(|w| w == "تَقْرِير".as_bytes()),
        "WAL must encrypt stored updates and intents"
    );
}

#[test]
fn foreign_client_ids_and_future_clock_deletes_are_refused_and_victim_still_commits() {
    // Test across BOTH Yrs (items, GC/collected ranges, deleted ranges, uploaded checkpoint,
    // mixed change, future-clock delete) AND Loro (foreign peer item, mixed foreign change,
    // uploaded checkpoint, future-clock dep)!

    // --- Part A: YrsV1 ---
    {
        let (scope, _key, wal, mut room) =
            setup_room(10, Codec::YrsV1, TestRoomPolicyGuard::permissive());
        let caps = EngineCapabilities {
            loro_enabled: false,
            yrs_enabled: true,
        };
        let attacker = make_session(scope, 1, 1, 100, DocumentRole::Editor);
        let victim = make_session(scope, 2, 2, 200, DocumentRole::Editor);
        let _ = connect_hello(&mut room, attacker.clone(), Codec::YrsV1, 0);
        let _ = connect_hello(&mut room, victim.clone(), Codec::YrsV1, 0);

        let dummy_intent = Intent::SetMetadata {
            key: String::from("k"),
            value: Some(String::from("v")),
        };
        let intent_json = serde_json::to_vec(&dummy_intent).unwrap();

        let attacks: Vec<(&str, Vec<u8>, WireErrorCode)> = vec![
            // 1. Foreign client ID as an item.
            (
                "foreign item",
                Lib0::default()
                    .var(1)
                    .section(1, 200, 0)
                    .string_in("content", "forged")
                    .deletes(&[]),
                WireErrorCode::ForeignClientId,
            ),
            // 2. Foreign client ID as a collected (GC) range.
            (
                "foreign gc range",
                Lib0::default().var(1).section(1, 200, 0).gc(5).deletes(&[]),
                WireErrorCode::ForeignClientId,
            ),
            // 3. Mixed into an otherwise valid change (own client 100 + victim client 200).
            (
                "mixed foreign + valid",
                Lib0::default()
                    .var(2)
                    .section(1, 100, 0)
                    .string_in("content", "ok")
                    .section(1, 200, 0)
                    .string_in("content", "evil")
                    .deletes(&[]),
                WireErrorCode::ForeignClientId,
            ),
            // 4. Delete of clocks nobody has written yet (future clocks of victim 200).
            (
                "future clock delete",
                Lib0::default().var(0).deletes(&[(200, 0, 50)]),
                WireErrorCode::FutureClockDelete,
            ),
        ];

        for (i, (label, raw, expected_code)) in attacks.into_iter().enumerate() {
            let offer = OfferMetadata::from_parts(
                OperationId(Uuid::from_u128(0xF100 + i as u128)),
                attacker.bound_peer,
                room.stamp(),
                intent_json.clone(),
                raw.len(),
                Digest(maktab_crypto::sha256(&raw)),
                1,
            )
            .unwrap();
            let resp = room.handle_client_offer(
                attacker.session_id,
                &offer,
                &raw,
                (i + 1) as u64,
                &OsRandom,
            );
            assert!(
                matches!(
                    resp.first(),
                    Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Error(e)))
                        if e.code == expected_code
                ),
                "Yrs attack `{label}` expected {expected_code:?}, got {resp:?}"
            );
            assert_eq!(room.room().head_lsn, 0, "zero WAL rows after `{label}`");
            assert_eq!(wal.receipt_count(scope), 0, "zero receipts after `{label}`");
            assert!(
                room.drain_subscriber(victim.session_id).is_empty(),
                "zero broadcast to victim after `{label}`"
            );
        }

        // 5. Foreign client ID inside an uploaded checkpoint.
        let forged_cp = Lib0::default()
            .var(1)
            .section(1, 200, 0)
            .string_in("content", "forged_cp")
            .deletes(&[]);
        assert_eq!(
            room.validate_client_checkpoint_upload(attacker.session_id, &forged_cp),
            Err(WireErrorCode::ForeignClientId)
        );

        // 6. Named victim writer's next honest edit STILL commits and reaches every client!
        let mut victim_eng = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec: Codec::YrsV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: victim.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let victim_batch = victim_eng
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: victim.actor_id,
                    peer: victim.bound_peer,
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("title"),
                    value: Some(String::from("تقرير آمن")),
                },
            )
            .unwrap();
        let v_offer = OfferMetadata::from_parts(
            victim_batch.op_id,
            victim_batch.peer,
            victim_batch.base.clone(),
            serde_json::to_vec(&victim_batch.intent).unwrap(),
            victim_batch.raw.len(),
            Digest(maktab_crypto::sha256(&victim_batch.raw)),
            1,
        )
        .unwrap();
        let v_resp =
            room.handle_client_offer(victim.session_id, &v_offer, &victim_batch.raw, 1, &OsRandom);
        assert!(matches!(
            v_resp.first(),
            Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
        ));
        assert_eq!(room.drain_subscriber(attacker.session_id).len(), 1);
        assert_eq!(room.drain_subscriber(victim.session_id).len(), 1);
    }

    // --- Part B: LoroV1 ---
    {
        let (scope, _key, wal, mut room) =
            setup_room(11, Codec::LoroV1, TestRoomPolicyGuard::permissive());
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        };
        let attacker = make_session(scope, 1, 1, 100, DocumentRole::Editor);
        let victim = make_session(scope, 2, 2, 200, DocumentRole::Editor);
        let _ = connect_hello(&mut room, attacker.clone(), Codec::LoroV1, 0);
        let _ = connect_hello(&mut room, victim.clone(), Codec::LoroV1, 0);

        let intent = Intent::SetMetadata {
            key: String::from("k"),
            value: Some(String::from("v")),
        };
        let intent_json = serde_json::to_vec(&intent).unwrap();

        // 1. Loro foreign client ID update (forged under victim peer 200).
        let doc_foreign = LoroDoc::new();
        doc_foreign.set_peer_id(200).unwrap();
        doc_foreign.get_map("doc_meta").insert("k", "v").unwrap();
        doc_foreign.commit();
        let raw_foreign = doc_foreign.export(ExportMode::all_updates()).unwrap();

        // 2. Loro mixed update (own peer 100 + victim peer 200 in one blob).
        let doc_mixed = LoroDoc::new();
        doc_mixed.set_peer_id(100).unwrap();
        doc_mixed.get_map("doc_meta").insert("k", "v").unwrap();
        doc_mixed.commit();
        doc_mixed.import(&raw_foreign).unwrap();
        let raw_mixed = doc_mixed.export(ExportMode::all_updates()).unwrap();

        // 3. Loro update depending on unwritten future clocks of victim peer 200.
        let doc_future_victim = LoroDoc::new();
        doc_future_victim.set_peer_id(200).unwrap();
        doc_future_victim
            .get_map("doc_meta")
            .insert("x", "1")
            .unwrap();
        doc_future_victim.commit();
        let victim_vv = doc_future_victim.oplog_vv();
        let doc_future_att = LoroDoc::new();
        doc_future_att.set_peer_id(100).unwrap();
        doc_future_att
            .import(&doc_future_victim.export(ExportMode::all_updates()).unwrap())
            .unwrap();
        doc_future_att.get_map("doc_meta").insert("k", "v").unwrap();
        doc_future_att.commit();
        let raw_future = doc_future_att
            .export(ExportMode::updates(&victim_vv))
            .unwrap();

        for (i, (label, raw, expected)) in [
            (
                "loro foreign peer",
                raw_foreign.clone(),
                WireErrorCode::ForeignClientId,
            ),
            ("loro mixed peer", raw_mixed, WireErrorCode::ForeignClientId),
            (
                "loro future clock",
                raw_future,
                WireErrorCode::FutureClockDelete,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let offer = OfferMetadata::from_parts(
                OperationId(Uuid::from_u128(0xF200 + i as u128)),
                attacker.bound_peer,
                room.stamp(),
                intent_json.clone(),
                raw.len(),
                Digest(maktab_crypto::sha256(&raw)),
                1,
            )
            .unwrap();
            let resp = room.handle_client_offer(
                attacker.session_id,
                &offer,
                &raw,
                (i + 1) as u64,
                &OsRandom,
            );
            assert!(
                matches!(
                    resp.first(),
                    Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Error(e)))
                        if e.code == expected
                ),
                "Loro attack `{label}` expected {expected:?}, got {resp:?}"
            );
            assert_eq!(room.room().head_lsn, 0);
            assert_eq!(wal.receipt_count(scope), 0);
            assert!(room.drain_subscriber(victim.session_id).is_empty());
        }

        // 4. Loro foreign client ID inside an uploaded checkpoint snapshot.
        let forged_snap = doc_foreign.export(ExportMode::Snapshot).unwrap();
        assert_eq!(
            room.validate_client_checkpoint_upload(attacker.session_id, &forged_snap),
            Err(WireErrorCode::ForeignClientId)
        );

        // 5. Victim's honest edit commits cleanly and broadcasts to both clients.
        let mut victim_eng = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: victim.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let vb = victim_eng
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: victim.actor_id,
                    peer: victim.bound_peer,
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("status"),
                    value: Some(String::from("ok")),
                },
            )
            .unwrap();
        let vo = OfferMetadata::from_parts(
            vb.op_id,
            vb.peer,
            vb.base.clone(),
            serde_json::to_vec(&vb.intent).unwrap(),
            vb.raw.len(),
            Digest(maktab_crypto::sha256(&vb.raw)),
            1,
        )
        .unwrap();
        let vr = room.handle_client_offer(victim.session_id, &vo, &vb.raw, 1, &OsRandom);
        assert!(matches!(
            vr.first(),
            Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
        ));
        assert_eq!(room.drain_subscriber(attacker.session_id).len(), 1);
        assert_eq!(room.drain_subscriber(victim.session_id).len(), 1);
    }
}

#[test]
fn security_denials_restore_fence_hidden_mutations_and_immediate_access_cutoff() {
    let locked_entity = EntityId(Uuid::from_u128(0xE999));
    let mut policy = TestRoomPolicyGuard::permissive();
    policy.locked_entities.insert(locked_entity);
    let (scope, _key, wal, mut room) = setup_room(20, Codec::LoroV1, policy);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    // 1. Upgrade guards: cross-region, wrong subprotocol, non-TLS, wrong Origin, unverified DPoP,
    //    tile-only link, and Vault room are all denied.
    let good_session = make_session(scope, 1, 1, 11, DocumentRole::Editor);
    let base_upgrade = WsUpgradeRequest {
        tls: true,
        host_region: HomeRegion::MeKsa,
        subprotocol: String::from(COLLAB_SUBPROTOCOL),
        auth: UpgradeAuth::WebSession {
            origin: String::from("https://me.maktab.hamzalabs.dev"),
            expected_origin: String::from("https://me.maktab.hamzalabs.dev"),
        },
        session: good_session.clone(),
    };
    assert_eq!(validate_ws_upgrade(&base_upgrade, room.room()), Ok(()));

    let mut wrong_region = base_upgrade.clone();
    wrong_region.host_region = HomeRegion::Eu;
    assert_eq!(
        validate_ws_upgrade(&wrong_region, room.room()),
        Err(WireErrorCode::RegionMismatch)
    );

    let mut bad_origin = base_upgrade.clone();
    bad_origin.auth = UpgradeAuth::WebSession {
        origin: String::from("https://evil.example"),
        expected_origin: String::from("https://me.maktab.hamzalabs.dev"),
    };
    assert_eq!(
        validate_ws_upgrade(&bad_origin, room.room()),
        Err(WireErrorCode::Denied)
    );

    let mut bad_dpop = base_upgrade.clone();
    bad_dpop.auth = UpgradeAuth::NativeDpop {
        dpop_verified: false,
    };
    assert_eq!(
        validate_ws_upgrade(&bad_dpop, room.room()),
        Err(WireErrorCode::Denied)
    );

    let mut tile_only = base_upgrade.clone();
    tile_only.session.tile_only = true;
    assert_eq!(
        validate_ws_upgrade(&tile_only, room.room()),
        Err(WireErrorCode::Denied)
    );

    let mut vault_room = room.room().clone();
    vault_room.is_vault = true;
    assert_eq!(
        validate_ws_upgrade(&base_upgrade, &vault_room),
        Err(WireErrorCode::Denied)
    );

    // 2. Connect editor and viewer; text WS frame is rejected & closes socket.
    let (mut editor_sock, _) = connect_hello(&mut room, good_session.clone(), Codec::LoroV1, 0);
    let viewer = make_session(scope, 2, 2, 22, DocumentRole::Viewer);
    let (mut viewer_sock, _) = connect_hello(&mut room, viewer.clone(), Codec::LoroV1, 0);
    let text_resp = viewer_sock.on_message(
        WsMessage::Text(String::from("hello")),
        10_100,
        &mut room,
        &OsRandom,
    );
    assert!(text_resp.contains(&WsMessage::Close));
    assert!(
        room.subscriber(viewer.session_id).is_none(),
        "closed viewer socket must unregister immediately"
    );

    // Connect a second live viewer so the ACL cutoff test closes both open sessions.
    let viewer2 = make_session(scope, 3, 3, 23, DocumentRole::Viewer);
    let (_viewer2_sock, _) = connect_hello(&mut room, viewer2, Codec::LoroV1, 0);

    // 3. Hidden extra mutation (declares Intent A, sends raw bytes containing Intent A + extra secret write).
    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: good_session.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let hidden_batch = eng
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: good_session.actor_id,
                peer: good_session.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::Compound(vec![
                Intent::SetMetadata {
                    key: String::from("visible"),
                    value: Some(String::from("ok")),
                },
                Intent::SetMetadata {
                    key: String::from("hidden"),
                    value: Some(String::from("sneaky")),
                },
            ]),
        )
        .unwrap();
    // Claim ONLY the visible intent while shipping raw bytes with both!
    let deceptive_offer = OfferMetadata::from_parts(
        hidden_batch.op_id,
        hidden_batch.peer,
        hidden_batch.base.clone(),
        serde_json::to_vec(&Intent::SetMetadata {
            key: String::from("visible"),
            value: Some(String::from("ok")),
        })
        .unwrap(),
        hidden_batch.raw.len(),
        Digest(maktab_crypto::sha256(&hidden_batch.raw)),
        1,
    )
    .unwrap();
    let hidden_res = room.handle_client_offer(
        good_session.session_id,
        &deceptive_offer,
        &hidden_batch.raw,
        1,
        &OsRandom,
    );
    assert!(matches!(
        hidden_res.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Error(e)))
            if e.code == WireErrorCode::Denied
    ));
    assert_eq!(room.room().head_lsn, 0);

    // 4. Locked entity & signature freeze denials.
    let mut eng2 = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: good_session.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let lock_batch = eng2
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: good_session.actor_id,
                peer: good_session.bound_peer,
                action_group: Uuid::from_u128(2),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::CreateNode {
                id: locked_entity,
                parent: None,
                index: Some(0),
                node_kind: String::from("cell"),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    let lock_offer = OfferMetadata::from_parts(
        lock_batch.op_id,
        lock_batch.peer,
        lock_batch.base.clone(),
        serde_json::to_vec(&lock_batch.intent).unwrap(),
        lock_batch.raw.len(),
        Digest(maktab_crypto::sha256(&lock_batch.raw)),
        1,
    )
    .unwrap();
    let lock_res = room.handle_client_offer(
        good_session.session_id,
        &lock_offer,
        &lock_batch.raw,
        2,
        &OsRandom,
    );
    assert!(matches!(
        lock_res.first(),
        Some(maktab_server::collab::RoomOutbound::Control(FrameBody::Error(e)))
            if e.code == WireErrorCode::Protected
    ));
    assert_eq!(room.room().head_lsn, 0);

    // 5. Immediate access change cuts off open connections!
    wal.bump_acl_generation(scope, 2);
    let closed_count = room.sync_access_from_store().unwrap();
    assert_eq!(closed_count, 2);
    let flushed = editor_sock.flush_room_queue(&mut room);
    assert!(flushed.contains(&WsMessage::Close));
    assert!(editor_sock.is_closed());
    let has_revoked_err = flushed.iter().any(|m| {
        if let WsMessage::Binary(b) = m {
            matches!(
                decode_frame(b, Some(scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Revoked
            )
        } else {
            false
        }
    });
    assert!(has_revoked_err, "access cutoff must emit ERROR(Revoked)");

    // 6. Restore fence blocks all reconnects until reconciled & lifted.
    wal.set_workspace_restore_state(scope, true, Uuid::from_u128(0xABCD));
    let mut post_restore_session = good_session;
    post_restore_session.acl_generation = 2;
    let (_, fenced_replies) = connect_hello(&mut room, post_restore_session, Codec::LoroV1, 0);
    assert!(fenced_replies.contains(&WsMessage::Close));
}

#[test]
fn telemetry_drops_all_secret_and_content_canaries_in_collab_events() {
    let dir = tempfile::tempdir().expect("temp log dir");
    let cfg = maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().to_path_buf(),
    };
    let _ = maktab_telemetry::init_telemetry(cfg);

    let canaries = [
        "CANARY_DOC_TEXT_تَقْرِير",
        "CANARY_PASSWORD_9911",
        "CANARY_OTP_482910",
        "CANARY_BEARER_TOKEN_XYZ",
        "CANARY_SHARE_CAP_SECRET",
        "CANARY_VAULT_KEY_HEX",
        "https://secret.example/token=abc",
        "C:\\Users\\secret\\payroll.docx",
    ];
    for canary in canaries {
        tracing::info!(
            name: "ws.negotiate",
            codec = "loro_v1",
            epoch = 1u64,
            lsn = 4u64,
            byte_count = 128u64,
            outcome = "imported",
            reason = "none",
            leaked_payload = canary,
            url = canary,
            filename = canary,
            "{canary}"
        );
        tracing::info!(
            name: "wal.commit",
            codec = "loro_v1",
            epoch = 1u64,
            fence = 2u64,
            lsn = 5u64,
            outcome = "committed",
            reason = "none",
            doc_body = canary,
            "{canary}"
        );
    }

    // Read every rotated JSON log file in `dir` and assert ZERO canaries appear.
    let mut combined = String::new();
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            combined.push_str(&std::fs::read_to_string(path).unwrap_or_default());
        }
    }
    for canary in canaries {
        assert!(
            !combined.contains(canary),
            "telemetry leaked canary `{canary}` into JSON logs!"
        );
    }
}

// ---------------------------------------------------------------------------
// Review round 1 & 2 regression tests (Items 4, 19, 23, 26)
// ---------------------------------------------------------------------------

#[test]
fn access_store_outage_fails_closed_and_idle_revoked_socket_cuts_off_on_tick() {
    let (scope, _key, wal, mut room) =
        setup_room(30, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(scope, 1, 1, 11, DocumentRole::Editor);
    let s2 = make_session(scope, 2, 2, 22, DocumentRole::Viewer);
    let (mut sock1, _) = connect_hello(&mut room, s1.clone(), Codec::LoroV1, 0);
    let (mut sock2, _) = connect_hello(&mut room, s2.clone(), Codec::LoroV1, 0);

    // 1. DB read outage during OFFER MUST fail closed (NOT keep old access working!).
    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: s1.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: s1.actor_id,
                peer: s1.bound_peer,
                action_group: Uuid::from_u128(1),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("outage"),
                value: Some(String::from("must_fail")),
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
    wal.set_fault(Some(WalFault::FailNextRead));
    let fail_offer = room.handle_client_offer(s1.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        fail_offer.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Unavailable
    ));
    assert_eq!(room.room().head_lsn, 0);

    // 2. DB read outage during NEED MUST also fail closed!
    wal.set_fault(Some(WalFault::FailNextRead));
    let fail_need = room.handle_need(
        s1.session_id,
        &maktab_protocol::collab::NeedPayload {
            after_lsn: 0,
            vector: Vec::new(),
            reason: maktab_protocol::collab::NeedReason::MissingTail,
        },
    );
    assert!(matches!(
        fail_need.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Unavailable
    ));

    // 3. Idle removed user MUST be cut off within ACCESS_RECHECK_INTERVAL_MS via `on_tick`
    //    WITHOUT sending any new message, and MUST stop receiving PRESENCE!
    wal.bump_acl_generation(scope, 2);
    let tick_out = sock2.on_tick(10_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(
        tick_out.contains(&WsMessage::Close),
        "idle removed socket must be closed by bounded on_tick hook"
    );
    assert!(sock2.is_closed());
    assert!(
        room.subscriber(s2.session_id).is_none(),
        "closed socket must be unregistered from room"
    );
    // Presence broadcast after cutoff must never reach sock2.
    room.handle_presence(
        s1.session_id,
        PresencePayload {
            session: s1.session_id,
            tick: 1,
            focus: String::from("p:1"),
            selection: None,
            ghost: None,
            viewport: None,
            following: None,
        },
    );
    assert!(sock2.flush_room_queue(&mut room).is_empty());
    let _ = sock1.on_tick(10_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
}

#[test]
fn offline_loro_edit_based_before_full_compaction_commits_via_kept_history() {
    let (scope, _key, _wal, mut room) =
        setup_room(31, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(scope, 1, 1, 10, DocumentRole::Editor);
    let s2 = make_session(scope, 2, 2, 20, DocumentRole::Editor);
    let _ = connect_hello(&mut room, s1.clone(), Codec::LoroV1, 0);
    let _ = connect_hello(&mut room, s2.clone(), Codec::LoroV1, 0);

    let new_eng = |peer: u64| {
        open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(peer),
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap()
    };
    let mut e1 = new_eng(10);
    let mut e2 = new_eng(20);
    let node_id = EntityId(Uuid::from_u128(0xE310));
    let o1 = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s1.actor_id,
        peer: PeerId(10),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let o2 = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s2.actor_id,
        peer: PeerId(20),
        action_group: Uuid::from_u128(2),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };

    // LSN 1 shared base: both clients see paragraph "بداية".
    let b1 = e1
        .transact(
            o1,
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
                    text: String::from("بداية"),
                },
            ]),
        )
        .unwrap();
    let offer1 = OfferMetadata::from_parts(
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
    let _ = room.handle_client_offer(s1.session_id, &offer1, &b1.raw, 1, &OsRandom);
    e2.import(&b1.raw).unwrap();

    // e2 goes offline and writes an edit based on LSN 1 (BEFORE compaction!).
    let offline_b = e2
        .transact(
            o2,
            Intent::TextInsert {
                target: node_id,
                pos: 0,
                text: String::from("[أوفلاين] "),
            },
        )
        .unwrap();

    // Meanwhile e1 commits 2 more edits and the room runs TWO full compactions with pruning ON,
    // advancing `floor_lsn = 3` and pruning LSN 1 from hot WAL!
    for idx in 2u64..=3 {
        let b = e1
            .transact(
                o1,
                Intent::SetMetadata {
                    key: format!("m{idx}"),
                    value: Some(String::from("ok")),
                },
            )
            .unwrap();
        let of = OfferMetadata::from_parts(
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
        let _ = room.handle_client_offer(s1.session_id, &of, &b.raw, idx, &OsRandom);
        let _ = room
            .compact_full(
                &OsRandom,
                CompactionConfig {
                    batch_threshold: 1,
                    tail_bytes_threshold: 1,
                    prune_covered_hot_rows: true,
                },
            )
            .unwrap();
    }
    assert_eq!(room.room().floor_lsn, 3);

    // e2 reconnects and offers its pre-compaction edit -> MUST commit cleanly via kept Loro history!
    let offline_offer = OfferMetadata::from_parts(
        offline_b.op_id,
        offline_b.peer,
        offline_b.base.clone(),
        serde_json::to_vec(&offline_b.intent).unwrap(),
        offline_b.raw.len(),
        Digest(maktab_crypto::sha256(&offline_b.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let ack = room.handle_client_offer(s2.session_id, &offline_offer, &offline_b.raw, 1, &OsRandom);
    assert!(
        matches!(ack.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 4),
        "pre-compaction offline Loro edit must commit via kept history, got {ack:?}"
    );
    assert_eq!(
        room.project().unwrap().plain_text(node_id).as_deref(),
        Some("[أوفلاين] بداية")
    );
}

#[test]
fn bounded_subscriber_and_room_memory_paged_replay_and_socket_unregister() {
    let (scope, _key, _wal, mut room) =
        setup_room(32, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let s1 = make_session(scope, 1, 1, 10, DocumentRole::Editor);
    let s_slow = make_session(scope, 2, 2, 20, DocumentRole::Viewer);
    let (mut sock1, _) = connect_hello(&mut room, s1.clone(), Codec::LoroV1, 0);
    let (mut sock_slow, _) = connect_hello(&mut room, s_slow.clone(), Codec::LoroV1, 0);

    // 1. Tight per-subscriber byte budget evicts slow consumer cleanly without unbounded memory!
    room.set_outbound_byte_budgets(256, 512);
    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(10),
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let origin = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: s1.actor_id,
        peer: PeerId(10),
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    for idx in 1u64..=4 {
        let b = eng
            .transact(
                origin,
                Intent::SetMetadata {
                    key: format!("big_{idx}"),
                    value: Some("x".repeat(120)),
                },
            )
            .unwrap();
        let of = OfferMetadata::from_parts(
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
        let _ = room.handle_client_offer(s1.session_id, &of, &b.raw, idx, &OsRandom);
        let _ = sock1.flush_room_queue(&mut room);
    }
    // Slow subscriber exceeded byte budget -> closed, with last_delivered_lsn still 0!
    assert!(room.subscriber(s_slow.session_id).unwrap().closed);
    assert_eq!(
        room.subscriber(s_slow.session_id)
            .unwrap()
            .last_delivered_lsn,
        0
    );
    let slow_out = sock_slow.flush_room_queue(&mut room);
    assert!(slow_out.contains(&WsMessage::Close));
    assert!(
        room.subscriber(s_slow.session_id).is_none(),
        "closing socket must unregister subscriber and free room memory"
    );
    assert!(room.room_queued_bytes() <= 512);

    // 2. Disconnecting sock1 explicitly unregisters it too!
    let _ = sock1.on_message(WsMessage::Close, 10_200, &mut room, &OsRandom);
    assert_eq!(room.subscriber_count(), 0);
    assert_eq!(room.room_queued_bytes(), 0);
}

#[test]
fn guest_expiry_and_login_session_revocation_cut_off_idle_sockets_and_deny_retries_and_commits() {
    let (scope, _key, wal, mut room) =
        setup_room(41, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    // Unexpired editor (no expiry), time-limited guest (expires at t = 15_000), and web-session user.
    let mut editor = make_session(scope, 1, 1, 41, DocumentRole::Editor);
    let mut guest = make_session(scope, 2, 2, 42, DocumentRole::Editor);
    let mut web_user = make_session(scope, 3, 3, 43, DocumentRole::Editor);
    let web_sid = Uuid::from_u128(0xABCD_0001);
    guest.expires_at_ms = Some(15_000);
    guest.auth_session = AuthSessionRef::NativeFamily(Uuid::from_u128(0xFA11_0002));
    web_user.auth_session = AuthSessionRef::WebSession(web_sid);
    editor.expires_at_ms = None;

    wal.set_member_access(scope, editor.actor_id, true, None);
    wal.set_member_access(scope, guest.actor_id, true, Some(15_000));
    wal.set_member_access(scope, web_user.actor_id, true, None);
    wal.set_auth_session_deadline(AuthSessionRef::WebSession(web_sid), 50_000);

    let (mut editor_sock, _) = connect_hello(&mut room, editor.clone(), Codec::LoroV1, 0);
    let (mut guest_sock, _) = connect_hello(&mut room, guest.clone(), Codec::LoroV1, 0);
    let (mut web_sock, _) = connect_hello(&mut room, web_user.clone(), Codec::LoroV1, 0);

    // 1. Before expiry (t = 12_000): guest commits edit 1 cleanly!
    let mut guest_eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: guest.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let g_origin = LocalOrigin {
        doc_id: scope.doc_id,
        account_id: guest.actor_id,
        peer: guest.bound_peer,
        action_group: Uuid::from_u128(1),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let b1 = guest_eng
        .transact(
            g_origin,
            Intent::SetMetadata {
                key: String::from("guest_ok"),
                value: Some(String::from("before_expiry")),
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
    let r1 = room.handle_client_offer(guest.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        r1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // 2. Expiry between validation and commit (`ExpireActorBeforeCommit`) writes ZERO WAL/receipt/outbox rows!
    let b2 = guest_eng
        .transact(
            g_origin,
            Intent::SetMetadata {
                key: String::from("guest_raced"),
                value: Some(String::from("must_not_commit")),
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
    wal.set_fault(Some(WalFault::ExpireActorBeforeCommit));
    let r_race = room.handle_client_offer(guest.session_id, &o2, &b2.raw, 2, &OsRandom);
    assert!(matches!(
        r_race.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e)))
            if e.code == WireErrorCode::Revoked
    ));
    assert_eq!(room.room().head_lsn, 1);
    assert_eq!(wal.receipt_count(scope), 1);

    // 3. Advance clock past guest expiry WITHOUT bumping acl_epoch:
    //    idle guest socket is cut off within ACCESS_RECHECK_INTERVAL_MS (1 s), while unexpired
    //    editor stays open and healthy!
    wal.advance_clock_ms(6_000); // now = 16_000 >= 15_000
    let guest_tick = guest_sock.on_tick(15_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(guest_tick.contains(&WsMessage::Close));
    assert!(guest_sock.is_closed());
    assert!(room.subscriber(guest.session_id).is_none());

    // Unexpired editor stays open!
    let editor_tick = editor_sock.on_tick(15_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(!editor_tick.contains(&WsMessage::Close));
    assert!(!editor_sock.is_closed());

    // 4. After expiry: upgrade, HELLO, NEED, PRESENCE, OFFER, AND duplicate-receipt retry ALL denied!
    let expired_upgrade = WsUpgradeRequest {
        tls: true,
        host_region: HomeRegion::MeKsa,
        subprotocol: String::from(COLLAB_SUBPROTOCOL),
        auth: UpgradeAuth::NativeDpop {
            dpop_verified: true,
        },
        session: guest.clone(),
    };
    assert_eq!(
        validate_ws_upgrade_at(&expired_upgrade, room.room(), Some(16_000)),
        Err(WireErrorCode::Revoked)
    );
    let hello_denied = room.handle_hello(
        guest.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: guest.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    assert!(hello_denied.iter().any(|m| matches!(
        m,
        RoomOutbound::Control(FrameBody::Error(e)) if e.code == WireErrorCode::Revoked
    )));
    // Duplicate-receipt retry of already-committed `o1` MUST be denied after expiry!
    let retry_denied = room.handle_client_offer(guest.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        retry_denied.first(),
        Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Revoked
    ));

    // 5. Web session logout cuts off idle `web_sock` on the 1 s recheck even without acl_epoch bump!
    wal.revoke_auth_session(AuthSessionRef::WebSession(web_sid));
    let web_tick = web_sock.on_tick(15_000 + ACCESS_RECHECK_INTERVAL_MS * 2, &mut room);
    assert!(web_tick.contains(&WsMessage::Close));
    assert!(web_sock.is_closed());
    assert!(room.subscriber(web_user.session_id).is_none());
    assert!(!editor_sock.is_closed());
}

#[test]
fn permanently_deleted_item_cuts_off_idle_readers_and_denies_all_operations() {
    let (scope, _key, wal, mut room) =
        setup_room(42, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let viewer = make_session(scope, 1, 1, 51, DocumentRole::Viewer);
    let (mut viewer_sock, _) = connect_hello(&mut room, viewer.clone(), Codec::LoroV1, 0);
    assert!(!viewer_sock.is_closed());

    // Permanently delete backing Drive item while viewer is idle -> 1 s tick MUST cut off with Denied!
    wal.delete_item(scope);
    let tick_out = viewer_sock.on_tick(10_000 + ACCESS_RECHECK_INTERVAL_MS, &mut room);
    assert!(tick_out.contains(&WsMessage::Close));
    assert!(viewer_sock.is_closed());
    assert!(room.subscriber(viewer.session_id).is_none());

    let has_denied = tick_out.iter().any(|m| {
        if let WsMessage::Binary(b) = m {
            matches!(
                decode_frame(b, Some(scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Denied
            )
        } else {
            false
        }
    });
    assert!(has_denied, "deleted item must emit ERROR(Denied)");

    // Reconnect attempt fails closed with Denied.
    let (_, reconn_out) = connect_hello(&mut room, viewer, Codec::LoroV1, 0);
    assert!(reconn_out.contains(&WsMessage::Close));
}

#[test]
fn c8_overlapping_loro_peer_clock_under_fresh_op_id_rejected() {
    let (scope, _key, wal, mut room) =
        setup_room(80, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let ed = make_session(scope, 1, 1, 81, DocumentRole::Editor);
    let (_sock, _) = connect_hello(&mut room, ed.clone(), Codec::LoroV1, 0);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: ed.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let b1 = eng
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: ed.actor_id,
                peer: ed.bound_peer,
                action_group: Uuid::from_u128(0x8101),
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
    let r1 = room.handle_client_offer(ed.session_id, &o1, &b1.raw, 1, &OsRandom);
    assert!(matches!(
        r1.first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));

    // Resubmit the EXACT same raw Loro bytes under a FRESH op_id and HIGHER peer_counter=2!
    let mut o_replay = o1.clone();
    o_replay.op_id = maktab_protocol::OperationId(Uuid::from_u128(0x8102));
    o_replay.peer_counter = Some(2);
    let r_replay = room.handle_client_offer(ed.session_id, &o_replay, &b1.raw, 2, &OsRandom);
    assert!(
        matches!(
            r_replay.first(),
            Some(RoomOutbound::Control(FrameBody::Error(_)))
        ),
        "C8: resubmitting overlapping Loro clock bytes under fresh op_id MUST be rejected, got {r_replay:?}"
    );
    assert_eq!(
        room.room().head_lsn,
        1,
        "C8: rejected overlapping replay must not create a second WAL row"
    );
    assert_eq!(
        wal.receipt_count(scope),
        1,
        "C8: rejected overlapping replay must not create a second receipt"
    );
}

#[test]
fn c9_undo_redo_equivalence_and_future_op_fail_closed() {
    let (scope, _key, _wal, mut room) =
        setup_room(81, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let alice = make_session(scope, 1, 1, 91, DocumentRole::Editor);
    let bob = make_session(scope, 2, 2, 92, DocumentRole::Editor);
    let (_sa, _) = connect_hello(&mut room, alice.clone(), Codec::LoroV1, 0);
    let (_sb, _) = connect_hello(&mut room, bob.clone(), Codec::LoroV1, 0);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    let mut eng_a = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: alice.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    let mut eng_b = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: bob.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();

    // Bob creates a paragraph with "BobSecret".
    let node_id = EntityId(Uuid::from_u128(0xE901));
    let b_create = eng_b
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: bob.actor_id,
                peer: bob.bound_peer,
                action_group: Uuid::from_u128(0x9201),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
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
                    text: String::from("BobSecret"),
                },
            ]),
        )
        .unwrap();
    let o_b = OfferMetadata::from_parts(
        b_create.op_id,
        b_create.peer,
        b_create.base.clone(),
        serde_json::to_vec(&b_create.intent).unwrap(),
        b_create.raw.len(),
        Digest(maktab_crypto::sha256(&b_create.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    assert!(matches!(
        room.handle_client_offer(bob.session_id, &o_b, &b_create.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
    ));
    eng_a.import(&b_create.raw).unwrap();

    // Attack A: Alice has NO prior edits yet, declares Intent::UndoStep, and sends SetMetadata!
    let mut evil_eng_a = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: alice.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    evil_eng_a.import(&b_create.raw).unwrap();
    let fake_meta = evil_eng_a
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: alice.actor_id,
                peer: alice.bound_peer,
                action_group: Uuid::from_u128(0x9101),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::SetMetadata {
                key: String::from("hijacked"),
                value: Some(String::from("yes")),
            },
        )
        .unwrap();
    let forged_undo_meta = OfferMetadata::from_parts(
        fake_meta.op_id,
        fake_meta.peer,
        fake_meta.base.clone(),
        serde_json::to_vec(&Intent::UndoStep {
            group: Uuid::from_u128(0x9101),
        })
        .unwrap(),
        fake_meta.raw.len(),
        Digest(maktab_crypto::sha256(&fake_meta.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    let r_forged_meta = room.handle_client_offer(
        alice.session_id,
        &forged_undo_meta,
        &fake_meta.raw,
        1,
        &OsRandom,
    );
    assert!(
        matches!(
            r_forged_meta.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Denied
        ),
        "C9: forged UndoStep carrying arbitrary SetMetadata MUST be denied, got {r_forged_meta:?}"
    );
    assert_eq!(room.room().head_lsn, 1);

    // Alice makes ONE legitimate edit ("AliceText") so she has real undo history.
    let a_edit = eng_a
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: alice.actor_id,
                peer: alice.bound_peer,
                action_group: Uuid::from_u128(0x9102),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::TextInsert {
                target: node_id,
                pos: 9,
                text: String::from("AliceText"),
            },
        )
        .unwrap();
    let o_a1 = OfferMetadata::from_parts(
        a_edit.op_id,
        a_edit.peer,
        a_edit.base.clone(),
        serde_json::to_vec(&a_edit.intent).unwrap(),
        a_edit.raw.len(),
        Digest(maktab_crypto::sha256(&a_edit.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    assert!(matches!(
        room.handle_client_offer(alice.session_id, &o_a1, &a_edit.raw, 1, &OsRandom)
            .first(),
        Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2
    ));

    // Attack B: Alice now has undo history, declares UndoStep, but tries to delete BOB's text!
    let mut evil_del = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: alice.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    evil_del.import(&b_create.raw).unwrap();
    evil_del.import(&a_edit.raw).unwrap();
    let del_bob = evil_del
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: alice.actor_id,
                peer: alice.bound_peer,
                action_group: Uuid::from_u128(0x9103),
                source: ActionSource::UserEdit,
                role: DocumentRole::Editor,
            },
            Intent::TextDelete {
                target: node_id,
                pos: 0,
                len: 9,
            },
        )
        .unwrap();
    let forged_undo_del = OfferMetadata::from_parts(
        del_bob.op_id,
        del_bob.peer,
        del_bob.base.clone(),
        serde_json::to_vec(&Intent::UndoStep {
            group: Uuid::from_u128(0x9102),
        })
        .unwrap(),
        del_bob.raw.len(),
        Digest(maktab_crypto::sha256(&del_bob.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r_forged_del = room.handle_client_offer(
        alice.session_id,
        &forged_undo_del,
        &del_bob.raw,
        2,
        &OsRandom,
    );
    assert!(
        matches!(
            r_forged_del.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Denied
        ),
        "C9: forged UndoStep deleting another actor's text MUST be denied, got {r_forged_del:?}"
    );
    assert_eq!(room.room().head_lsn, 2);

    // Attack C: Send a Loro Future op (`LoroCounter` -> `JsonOpContent::Future`) under UndoStep!
    let base_cp = eng_a
        .checkpoint(maktab_protocol::collab::Cut::Full)
        .unwrap();
    let future_doc = loro::LoroDoc::new();
    future_doc.set_peer_id(alice.bound_peer.0).unwrap();
    future_doc.import(&base_cp.snapshot).unwrap();
    let before_vv = future_doc.oplog_vv();
    future_doc
        .get_counter("sneaky_counter")
        .increment(1.0)
        .unwrap();
    future_doc.commit();
    let future_raw = future_doc
        .export(loro::ExportMode::updates(&before_vv))
        .unwrap();
    let future_offer = OfferMetadata::from_parts(
        maktab_protocol::OperationId(Uuid::from_u128(0x910F)),
        alice.bound_peer,
        base_cp.at.clone(),
        serde_json::to_vec(&Intent::UndoStep {
            group: Uuid::from_u128(0x9102),
        })
        .unwrap(),
        future_raw.len(),
        Digest(maktab_crypto::sha256(&future_raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r_future =
        room.handle_client_offer(alice.session_id, &future_offer, &future_raw, 2, &OsRandom);
    assert!(
        matches!(
            r_future.first(),
            Some(RoomOutbound::Control(FrameBody::Error(_)))
        ),
        "C9: unsupported Loro Future op MUST fail closed, got {r_future:?}"
    );
    assert_eq!(room.room().head_lsn, 2);

    // A2 / B8: Raw `UndoStep` / `RedoStep` wire labels are refused unconditionally (even for an
    // actor's own prior edit) so forged undo labels can never bypass primitive equivalence.
    let undo_prep = eng_a
        .prepare_undo(LocalOrigin {
            doc_id: scope.doc_id,
            account_id: alice.actor_id,
            peer: alice.bound_peer,
            action_group: Uuid::from_u128(0x9102),
            source: ActionSource::Undo,
            role: DocumentRole::Editor,
        })
        .unwrap();
    let raw_undo_batch = eng_a.commit_prepared(undo_prep).unwrap();
    let raw_undo_offer = OfferMetadata::from_parts(
        raw_undo_batch.op_id,
        raw_undo_batch.peer,
        raw_undo_batch.base.clone(),
        serde_json::to_vec(&raw_undo_batch.intent).unwrap(),
        raw_undo_batch.raw.len(),
        Digest(maktab_crypto::sha256(&raw_undo_batch.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r_raw_undo = room.handle_client_offer(
        alice.session_id,
        &raw_undo_offer,
        &raw_undo_batch.raw,
        2,
        &OsRandom,
    );
    assert!(
        matches!(
            r_raw_undo.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Denied
        ),
        "A2/B8: raw UndoStep wire label MUST be refused unconditionally, got {r_raw_undo:?}"
    );
    assert_eq!(room.room().head_lsn, 2);

    // Positive case: Honest undo & redo sent as verified ordinary typed intents commit cleanly!
    let mut eng_typed = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: alice.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();
    eng_typed.import(&b_create.raw).unwrap();
    eng_typed.import(&a_edit.raw).unwrap();
    let typed_undo = eng_typed
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: alice.actor_id,
                peer: alice.bound_peer,
                action_group: Uuid::from_u128(0x9105),
                source: ActionSource::Bot,
                role: DocumentRole::Editor,
            },
            Intent::TextDelete {
                target: node_id,
                pos: 9,
                len: 9,
            },
        )
        .unwrap();
    let typed_undo_offer = OfferMetadata::from_parts(
        typed_undo.op_id,
        typed_undo.peer,
        typed_undo.base.clone(),
        serde_json::to_vec(&typed_undo.intent).unwrap(),
        typed_undo.raw.len(),
        Digest(maktab_crypto::sha256(&typed_undo.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(2);
    let r_undo = room.handle_client_offer(
        alice.session_id,
        &typed_undo_offer,
        &typed_undo.raw,
        2,
        &OsRandom,
    );
    assert!(
        matches!(
            r_undo.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 3
        ),
        "A2/B8: honest typed undo intent must commit cleanly, got {r_undo:?}"
    );

    let typed_redo = eng_typed
        .transact(
            LocalOrigin {
                doc_id: scope.doc_id,
                account_id: alice.actor_id,
                peer: alice.bound_peer,
                action_group: Uuid::from_u128(0x9106),
                source: ActionSource::Bot,
                role: DocumentRole::Editor,
            },
            Intent::TextInsert {
                target: node_id,
                pos: 9,
                text: String::from("AliceText"),
            },
        )
        .unwrap();
    let typed_redo_offer = OfferMetadata::from_parts(
        typed_redo.op_id,
        typed_redo.peer,
        typed_redo.base.clone(),
        serde_json::to_vec(&typed_redo.intent).unwrap(),
        typed_redo.raw.len(),
        Digest(maktab_crypto::sha256(&typed_redo.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(3);
    let r_redo = room.handle_client_offer(
        alice.session_id,
        &typed_redo_offer,
        &typed_redo.raw,
        3,
        &OsRandom,
    );
    assert!(
        matches!(
            r_redo.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 4
        ),
        "A2/B8: honest typed redo intent must commit cleanly, got {r_redo:?}"
    );
}

#[test]
fn c13_two_offline_edits_after_full_compaction_both_commit_via_head_history() {
    for (seed, codec) in [(82u128, Codec::LoroV1), (83u128, Codec::YrsV1)] {
        let (scope, _key, _wal, mut room) =
            setup_room(seed, codec, TestRoomPolicyGuard::permissive());
        let alice = make_session(scope, 1, 1, 101, DocumentRole::Editor);
        let bob = make_session(scope, 2, 2, 102, DocumentRole::Editor);
        let (_sa, _) = connect_hello(&mut room, alice.clone(), codec, 0);
        let (_sb, _) = connect_hello(&mut room, bob.clone(), codec, 0);
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };

        // Alice authors TWO offline edits A1 and A2 BEFORE Bob edits and BEFORE full compaction.
        let mut eng_a = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: alice.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let a1 = eng_a
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: alice.actor_id,
                    peer: alice.bound_peer,
                    action_group: Uuid::from_u128(0xA101),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("a1"),
                    value: Some(String::from("v1")),
                },
            )
            .unwrap();
        let a2 = eng_a
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: alice.actor_id,
                    peer: alice.bound_peer,
                    action_group: Uuid::from_u128(0xA102),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("a2"),
                    value: Some(String::from("v2")),
                },
            )
            .unwrap();

        // Bob commits an edit while Alice is offline, and the room runs FULL compaction at LSN 1.
        let mut eng_b = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: bob.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let b1 = eng_b
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: bob.actor_id,
                    peer: bob.bound_peer,
                    action_group: Uuid::from_u128(0xB101),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("b1"),
                    value: Some(String::from("vb")),
                },
            )
            .unwrap();
        let o_b1 = OfferMetadata::from_parts(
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
            room.handle_client_offer(bob.session_id, &o_b1, &b1.raw, 1, &OsRandom)
                .first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
        ));
        room.compact_full(
            &OsRandom,
            maktab_server::collab::CompactionConfig::default(),
        )
        .unwrap();
        assert_eq!(room.room().floor_lsn, 1);

        // Alice reconnects and submits A1 (base = empty) -> commits at LSN 2.
        let o_a1 = OfferMetadata::from_parts(
            a1.op_id,
            a1.peer,
            a1.base.clone(),
            serde_json::to_vec(&a1.intent).unwrap(),
            a1.raw.len(),
            Digest(maktab_crypto::sha256(&a1.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(1);
        let r_a1 = room.handle_client_offer(alice.session_id, &o_a1, &a1.raw, 1, &OsRandom);
        assert!(
            matches!(r_a1.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2),
            "C13/B12 ({codec:?}): first offline edit A1 after full compaction must commit, got {r_a1:?}"
        );

        // Alice submits A2 (base = {A1}, which does NOT include floor's B1, and floor does NOT include A1!)
        // MUST reconstruct A2's base from full head_checkpoint (which holds {B1, A1}) and commit at LSN 3!
        let o_a2 = OfferMetadata::from_parts(
            a2.op_id,
            a2.peer,
            a2.base.clone(),
            serde_json::to_vec(&a2.intent).unwrap(),
            a2.raw.len(),
            Digest(maktab_crypto::sha256(&a2.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(2);
        let r_a2 = room.handle_client_offer(alice.session_id, &o_a2, &a2.raw, 2, &OsRandom);
        assert!(
            matches!(
                r_a2.first(),
                Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 3
            ),
            "C13/B12 ({codec:?}): second offline edit A2 after full compaction MUST commit (not NeedBase), got {r_a2:?}"
        );
    }
}

#[test]
fn a1_active_web_editor_renews_idle_and_honours_extended_deadline() {
    let (scope, _key, wal, mut room) =
        setup_room(90, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };

    // 1. Active web editor editing past 31+ minutes of fake time stays connected;
    //    real edits & user-input presence renew idle_until (throttled ~1/min), while
    //    automatic PING/empty presence do NOT renew idle_until!
    let active_sid = Uuid::from_u128(0xA100_0001);
    let mut active = make_session(scope, 1, 1, 111, DocumentRole::Editor);
    active.auth_session = AuthSessionRef::WebSession(active_sid);
    // Initial idle = +30 min (1_800_000 ms), absolute = +120 min (7_200_000 ms).
    let t0 = wal.now_ms();
    wal.set_web_session_windows(active_sid, t0 + 1_800_000, t0 + 7_200_000);
    let (mut active_sock, _) = connect_hello(&mut room, active.clone(), Codec::LoroV1, 0);

    // Truly idle editor starts with the same 30-min idle window.
    let idle_sid = Uuid::from_u128(0xA100_0002);
    let mut idle_user = make_session(scope, 2, 2, 112, DocumentRole::Editor);
    idle_user.auth_session = AuthSessionRef::WebSession(idle_sid);
    wal.set_web_session_windows(idle_sid, t0 + 1_800_000, t0 + 7_200_000);
    let (mut idle_sock, _) = connect_hello(&mut room, idle_user.clone(), Codec::LoroV1, 0);

    // HTTP-renewed + extended-membership editor: initially expires at +30 min, then extended!
    let ext_sid = Uuid::from_u128(0xA100_0003);
    let mut ext_user = make_session(scope, 3, 3, 113, DocumentRole::Editor);
    ext_user.auth_session = AuthSessionRef::WebSession(ext_sid);
    wal.set_web_session_windows(ext_sid, t0 + 1_800_000, t0 + 7_200_000);
    wal.set_member_access(scope, ext_user.actor_id, true, Some(t0 + 1_800_000));
    let (mut ext_sock, _) = connect_hello(&mut room, ext_user.clone(), Codec::LoroV1, 0);

    let mut eng = open_engine(
        EngineConfig {
            doc_id: scope.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: active.bound_peer,
            manifest: Digest([0x44; 32]),
        },
        caps,
    )
    .unwrap();

    // Send an edit every 10 minutes across 40 minutes (well past the 30-minute idle limit!),
    // keeping the room's 15 s writer lease alive as a live server node does.
    // Also send PING + empty presence on `idle_sock` to prove non-input traffic does NOT renew idle_until.
    let mut mono = 10_000u64;
    for step in 1u64..=4 {
        for _ in 0..60 {
            wal.advance_clock_ms(10_000);
            room.renew_lease().unwrap();
        }
        mono += 600_000;

        // Extend `ext_user`'s HTTP idle_until AND membership expiry at t = +20 min!
        if step == 2 {
            let now = wal.now_ms();
            wal.set_web_session_windows(ext_sid, now + 3_600_000, t0 + 7_200_000);
            wal.set_member_access(scope, ext_user.actor_id, true, Some(now + 3_600_000));
        }

        // On `idle_sock`: send automatic PING + empty presence -> MUST NOT touch web session!
        if !idle_sock.is_closed() {
            let ping = encode_frame(
                scope.doc_id,
                1,
                100 + step as u32,
                &FrameBody::Ping(PingPongPayload { nonce: step }),
            )
            .unwrap();
            let _ = idle_sock.on_message(WsMessage::Binary(ping), mono, &mut room, &OsRandom);
            room.handle_presence_at(
                idle_user.session_id,
                PresencePayload {
                    session: idle_user.session_id,
                    tick: step,
                    focus: String::new(),
                    selection: None,
                    ghost: None,
                    viewport: None,
                    following: None,
                },
                mono,
            );
        }

        // On `active_sock`: commit a real edit -> renews `idle_until` (throttled ~1/min)!
        let b = eng
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: active.actor_id,
                    peer: active.bound_peer,
                    action_group: Uuid::from_u128(0xA100 + u128::from(step)),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: format!("min_{}", step * 10),
                    value: Some(String::from("typing")),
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
        .with_peer_counter(step);
        let fo = encode_frame(scope.doc_id, 1, (step * 2) as u32, &FrameBody::Offer(o)).unwrap();
        let fu = encode_frame(
            scope.doc_id,
            1,
            (step * 2 + 1) as u32,
            &FrameBody::Update(b.raw),
        )
        .unwrap();
        let _ = active_sock.on_message(WsMessage::Binary(fo), mono, &mut room, &OsRandom);
        let res = active_sock.on_message(WsMessage::Binary(fu), mono + 1, &mut room, &OsRandom);
        assert!(
            res.iter()
                .any(|m| matches!(m, WsMessage::Binary(bytes) if matches!(
                    decode_frame(bytes, Some(scope.doc_id)).map(|f| f.body),
                    Ok(FrameBody::Ack(a)) if a.lsn == step
                ))),
            "A1: active editor at +{} min must stay connected and commit, got {res:?}",
            step * 10
        );

        let _ = active_sock.on_tick(mono + ACCESS_RECHECK_INTERVAL_MS, &mut room);
        let ext_tick = ext_sock.on_tick(mono + ACCESS_RECHECK_INTERVAL_MS, &mut room);
        // Reply PONG to server PING heartbeats on `ext_sock` so heartbeat timeout does not fire.
        for msg in &ext_tick {
            if let WsMessage::Binary(bytes) = msg {
                if let Ok(FrameBody::Ping(p)) =
                    decode_frame(bytes, Some(scope.doc_id)).map(|f| f.body)
                {
                    let pong =
                        encode_frame(scope.doc_id, 1, 200 + step as u32, &FrameBody::Pong(p))
                            .unwrap();
                    let _ = ext_sock.on_message(
                        WsMessage::Binary(pong),
                        mono + ACCESS_RECHECK_INTERVAL_MS + 1,
                        &mut room,
                        &OsRandom,
                    );
                }
            }
        }
        let idle_tick = idle_sock.on_tick(mono + ACCESS_RECHECK_INTERVAL_MS, &mut room);
        if step == 3 {
            // At +30 min, idle tab MUST be cut off with retryable SessionExpired (NOT Revoked)!
            assert!(
                idle_tick.contains(&WsMessage::Close) && idle_sock.is_closed(),
                "A1: truly idle tab must time out at 30 min despite PING/empty presence"
            );
            let saw_session_expired = idle_tick.iter().any(|m| {
                if let WsMessage::Binary(bytes) = m {
                    matches!(
                        decode_frame(bytes, Some(scope.doc_id)).map(|f| f.body),
                        Ok(FrameBody::Error(e))
                            if e.code == WireErrorCode::SessionExpired && e.retryable
                    )
                } else {
                    false
                }
            });
            assert!(
                saw_session_expired,
                "A1: idle timeout must emit retryable SessionExpired (not Revoked)"
            );
        }
    }

    // Active editor AND HTTP-renewed/extended-membership editor are BOTH still connected at +40 min!
    assert!(!active_sock.is_closed());
    assert!(!ext_sock.is_closed());

    // Verify 60-second touch throttle: rapid user presence within SESSION_TOUCH_THROTTLE_MS
    // does NOT issue extra touch_web_session calls, while presence after 60 s DOES!
    let touches_before = wal.touch_session_calls();
    room.handle_presence_at(
        active.session_id,
        PresencePayload {
            session: active.session_id,
            tick: 10,
            focus: String::from("node-1"),
            selection: None,
            ghost: None,
            viewport: None,
            following: None,
        },
        mono + 5_000,
    );
    assert_eq!(
        wal.touch_session_calls(),
        touches_before,
        "A1: touch_web_session must be throttled within 60 s"
    );
    room.handle_presence_at(
        active.session_id,
        PresencePayload {
            session: active.session_id,
            tick: 11,
            focus: String::from("node-2"),
            selection: None,
            ghost: None,
            viewport: None,
            following: None,
        },
        mono + SESSION_TOUCH_THROTTLE_MS + 1_000,
    );
    assert_eq!(
        wal.touch_session_calls(),
        touches_before + 1,
        "A1: distinct user presence after throttle interval must renew idle_until"
    );

    // 2. Logout cuts off `ext_sock` within 1 s with non-retryable Revoked!
    wal.revoke_auth_session(AuthSessionRef::WebSession(ext_sid));
    let logout_tick = ext_sock.on_tick(mono + SESSION_TOUCH_THROTTLE_MS + 2_000, &mut room);
    assert!(logout_tick.contains(&WsMessage::Close) && ext_sock.is_closed());
    let saw_revoked = logout_tick.iter().any(|m| {
        if let WsMessage::Binary(bytes) = m {
            matches!(
                decode_frame(bytes, Some(scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::Revoked && !e.retryable
            )
        } else {
            false
        }
    });
    assert!(saw_revoked, "A1: logout must still emit Revoked");

    // 3. Absolute limit (`absolute_until` = t0 + 120 min) MUST cut off even an active editor!
    wal.advance_clock_ms(5_000_000); // now > t0 + 7_200_000
    let abs_tick = active_sock.on_tick(mono + 5_000_000, &mut room);
    assert!(
        abs_tick.contains(&WsMessage::Close) && active_sock.is_closed(),
        "A1: absolute_until must still end even an active editor's session"
    );
    let saw_abs_expired = abs_tick.iter().any(|m| {
        if let WsMessage::Binary(bytes) = m {
            matches!(
                decode_frame(bytes, Some(scope.doc_id)).map(|f| f.body),
                Ok(FrameBody::Error(e)) if e.code == WireErrorCode::SessionExpired && e.retryable
            )
        } else {
            false
        }
    });
    assert!(
        saw_abs_expired,
        "A1: absolute session limit must emit retryable SessionExpired"
    );
}

#[test]
fn a3_missing_auth_session_fails_closed_at_upgrade() {
    let (scope, _key, _wal, room) =
        setup_room(93, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let web_auth = UpgradeAuth::WebSession {
        origin: String::from("https://me.maktab.hamzalabs.dev"),
        expected_origin: String::from("https://me.maktab.hamzalabs.dev"),
    };

    // 1. TestUnchecked fails closed at WebSocket upgrade!
    let mut sess = make_session(scope, 1, 1, 118, DocumentRole::Editor);
    sess.auth_session = AuthSessionRef::TestUnchecked;
    let upgrade = WsUpgradeRequest {
        tls: true,
        host_region: HomeRegion::MeKsa,
        subprotocol: String::from(COLLAB_SUBPROTOCOL),
        auth: web_auth.clone(),
        session: sess.clone(),
    };
    assert_eq!(
        validate_ws_upgrade_at(&upgrade, room.room(), None),
        Err(WireErrorCode::Denied),
        "A3: TestUnchecked auth_session MUST fail closed at WebSocket upgrade"
    );

    // 2. Nil session UUID fails closed at WebSocket upgrade!
    sess.auth_session = AuthSessionRef::WebSession(Uuid::nil());
    let nil_upgrade = WsUpgradeRequest {
        session: sess.clone(),
        ..upgrade.clone()
    };
    assert_eq!(
        validate_ws_upgrade_at(&nil_upgrade, room.room(), None),
        Err(WireErrorCode::Denied),
        "A3: nil WebSession UUID MUST fail closed at WebSocket upgrade"
    );

    // 3. Mismatched NativeFamily on WebSession upgrade fails closed!
    sess.auth_session = AuthSessionRef::NativeFamily(Uuid::from_u128(0xFA11_0118));
    let mismatch_upgrade = WsUpgradeRequest {
        session: sess.clone(),
        ..upgrade.clone()
    };
    assert_eq!(
        validate_ws_upgrade_at(&mismatch_upgrade, room.room(), None),
        Err(WireErrorCode::Denied),
        "A3: mismatched UpgradeAuth vs AuthSessionRef MUST fail closed"
    );

    // 4. Valid non-nil WebSession matching UpgradeAuth::WebSession succeeds!
    sess.auth_session = AuthSessionRef::WebSession(Uuid::from_u128(0x5E55_0118));
    let valid_upgrade = WsUpgradeRequest {
        session: sess,
        ..upgrade
    };
    assert_eq!(
        validate_ws_upgrade_at(&valid_upgrade, room.room(), None),
        Ok(())
    );
}

#[test]
fn a5_monotonic_tick_clock_does_not_corrupt_unix_database_deadlines() {
    let (scope, _key, wal, mut room) =
        setup_room(94, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    // Database Unix clock is ~10_000; membership expires at 60_000 (50 s in the future).
    let mut sess = make_session(scope, 1, 1, 119, DocumentRole::Editor);
    sess.expires_at_ms = Some(60_000);
    wal.set_member_access(scope, sess.actor_id, true, Some(60_000));
    // Monotonic clock is COMPLETELY independent (e.g., process uptime = 500_000 > 60_000)!
    let mut sock = CollabSocketSession::new(sess.clone(), 500_000);
    let h = encode_frame(
        scope.doc_id,
        1,
        1,
        &FrameBody::Hello(HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: sess.bound_peer,
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        }),
    )
    .unwrap();
    let r = sock.on_message(WsMessage::Binary(h), 500_000, &mut room, &OsRandom);
    assert!(
        !r.contains(&WsMessage::Close) && !sock.is_closed(),
        "A5: monotonic clock (500_000) MUST NOT falsely expire a DB Unix deadline (60_000 when DB now=10_000)"
    );
}

#[test]
fn a4_presence_uses_cached_access_and_tick_batches_50_subscribers_in_one_query() {
    let (scope, _key, wal, mut room) =
        setup_room(95, Codec::LoroV1, TestRoomPolicyGuard::permissive());
    let mut sessions = Vec::new();
    for i in 1u128..=50 {
        let s = make_session(scope, i, i, 200 + i as u64, DocumentRole::Editor);
        let (_sock, _) = connect_hello(&mut room, s.clone(), Codec::LoroV1, 0);
        sessions.push(s);
    }

    // 1. One 1 s tick with 50 connected subscribers MUST batch all 50 into ONE actor query!
    wal.reset_call_counts();
    let closed = room.tick_access_recheck(20_000).unwrap();
    assert_eq!(closed, 0);
    let (load_calls, actor_calls) = wal.call_counts();
    assert!(
        load_calls <= 1 && actor_calls <= 1,
        "A4: 1 s tick for 50 subscribers must batch into <=1 load_room + <=1 actor query, got load={load_calls}, actor={actor_calls}"
    );

    // 2. Sending 50 presence frames within the 1 s window MUST use cached access state (0 DB queries)!
    wal.reset_call_counts();
    for s in &sessions {
        room.handle_presence(
            s.session_id,
            PresencePayload {
                session: s.session_id,
                tick: 1,
                focus: String::new(),
                selection: None,
                ghost: None,
                viewport: None,
                following: None,
            },
        );
    }
    let (pres_load, pres_actor) = wal.call_counts();
    assert_eq!(
        (pres_load, pres_actor),
        (0, 0),
        "A4: presence frames within the 1 s recheck window must not hit DB (got load={pres_load}, actor={pres_actor})"
    );
}

#[test]
fn a2_anagram_undo_step_refused_on_both_loro_and_yrs() {
    for (seed, codec) in [(91u128, Codec::LoroV1), (92u128, Codec::YrsV1)] {
        let (scope, _key, _wal, mut room) =
            setup_room(seed, codec, TestRoomPolicyGuard::permissive());
        let alice = make_session(scope, 1, 1, 115, DocumentRole::Editor);
        let (_sa, _) = connect_hello(&mut room, alice.clone(), codec, 0);
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let mut eng = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: alice.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let node_id = EntityId(Uuid::from_u128(0xEA20 + seed));
        let b1 = eng
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: alice.actor_id,
                    peer: alice.bound_peer,
                    action_group: Uuid::from_u128(0xA201),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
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
                        text: String::from("hello"),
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
            room.handle_client_offer(alice.session_id, &o1, &b1.raw, 1, &OsRandom)
                .first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
        ));

        // Craft an ANAGRAM ("olleh") using only existing letters from "hello", labelled UndoStep!
        let b_anagram = eng
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: alice.actor_id,
                    peer: alice.bound_peer,
                    action_group: Uuid::from_u128(0xA202),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: node_id,
                    pos: 5,
                    text: String::from("olleh"),
                },
            )
            .unwrap();
        let o_anagram = OfferMetadata::from_parts(
            b_anagram.op_id,
            b_anagram.peer,
            b_anagram.base.clone(),
            serde_json::to_vec(&Intent::UndoStep {
                group: Uuid::from_u128(0xA201),
            })
            .unwrap(),
            b_anagram.raw.len(),
            Digest(maktab_crypto::sha256(&b_anagram.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(2);
        let res =
            room.handle_client_offer(alice.session_id, &o_anagram, &b_anagram.raw, 2, &OsRandom);
        assert!(
            matches!(
                res.first(),
                Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::Denied
            ),
            "A2 ({codec:?}): anagram text labelled UndoStep MUST be refused, got {res:?}"
        );
        assert_eq!(room.room().head_lsn, 1);
    }
}

#[test]
fn b1_server_accepts_new_deletions_and_rejects_true_replay_both_engines() {
    for (seed, codec) in [(96u128, Codec::LoroV1), (97u128, Codec::YrsV1)] {
        let (scope, _key, wal, mut room) =
            setup_room(seed, codec, TestRoomPolicyGuard::permissive());
        let alice = make_session(scope, 1, 1, 121, DocumentRole::Editor);
        let bob = make_session(scope, 2, 2, 122, DocumentRole::Editor);
        let (_sa, _) = connect_hello(&mut room, alice.clone(), codec, 0);
        let (_sb, _) = connect_hello(&mut room, bob.clone(), codec, 0);
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let mut eng_a = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: alice.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();
        let mut eng_b = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: bob.bound_peer,
                manifest: Digest([0x44; 32]),
            },
            caps,
        )
        .unwrap();

        let p1 = EntityId(Uuid::from_u128(0xEB10 + seed));
        let p2 = EntityId(Uuid::from_u128(0xEB20 + seed));
        let mut seq = 0u64;
        let mut commit_a = |room: &mut RoomActor<_, _, _>, intent: Intent| {
            seq += 1;
            let b = eng_a
                .transact(
                    LocalOrigin {
                        doc_id: scope.doc_id,
                        account_id: alice.actor_id,
                        peer: alice.bound_peer,
                        action_group: Uuid::from_u128(0xB100 + u128::from(seq)),
                        source: ActionSource::UserEdit,
                        role: DocumentRole::Editor,
                    },
                    intent,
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
            .with_peer_counter(seq);
            let res = room.handle_client_offer(alice.session_id, &o, &b.raw, seq, &OsRandom);
            (b, o, res)
        };

        // 1. Seed initial text + bold mark + metadata + second block.
        let (b_seed, _, r_seed) = commit_a(
            &mut room,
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
                    key: String::from("m1"),
                    value: Some(String::from("v1")),
                },
                Intent::CreateNode {
                    id: p2,
                    parent: None,
                    index: Some(1),
                    node_kind: String::from("paragraph"),
                    attrs: BTreeMap::new(),
                },
            ]),
        );
        assert!(matches!(
            r_seed.first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 1
        ));
        eng_b.import(&b_seed.raw).unwrap();

        // 2. Pure text deletion -> MUST commit (LSN 2)!
        let (b_tdel, o_tdel, r_tdel) = commit_a(
            &mut room,
            Intent::TextDelete {
                target: p1,
                pos: 5,
                len: 5,
            },
        );
        assert!(
            matches!(r_tdel.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 2),
            "B1 ({codec:?}): text deletion-only update MUST commit, got {r_tdel:?}"
        );

        // 3. Exact replay of the deletion bytes under a FRESH op_id and higher counter -> DuplicateConflict!
        let mut o_replay = o_tdel.clone();
        let replay_ctr = o_tdel.peer_counter.unwrap() + 1;
        o_replay.op_id = maktab_protocol::OperationId(Uuid::from_u128(0xB1FF_0001 + seed));
        o_replay.peer_counter = Some(replay_ctr);
        let r_replay = room.handle_client_offer(
            alice.session_id,
            &o_replay,
            &b_tdel.raw,
            replay_ctr,
            &OsRandom,
        );
        assert!(
            matches!(
                r_replay.first(),
                Some(RoomOutbound::Control(FrameBody::Error(e)))
                    if e.code == WireErrorCode::DuplicateConflict
            ),
            "B1 ({codec:?}): exact replay of deletion MUST be refused as DuplicateConflict, got {r_replay:?}"
        );
        assert_eq!(room.room().head_lsn, 2);
        assert_eq!(wal.receipt_count(scope), 2);

        // 4. Mark removal -> MUST commit (LSN 3)!
        let (_b_mrem, _, r_mrem) = commit_a(
            &mut room,
            Intent::TextUnmark {
                target: p1,
                start: 0,
                end: 5,
                key: String::from("bold"),
            },
        );
        assert!(
            matches!(r_mrem.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 3),
            "B1 ({codec:?}): mark removal MUST commit, got {r_mrem:?}"
        );

        // 5. Metadata removal -> MUST commit (LSN 4)!
        let (_b_mdel, _, r_mdel) = commit_a(
            &mut room,
            Intent::SetMetadata {
                key: String::from("m1"),
                value: None,
            },
        );
        assert!(
            matches!(r_mdel.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 4),
            "B1 ({codec:?}): metadata removal MUST commit, got {r_mdel:?}"
        );

        // 6. Block delete -> MUST commit (LSN 5)!
        let (_b_bdel, _, r_bdel) = commit_a(&mut room, Intent::DeleteNode { id: p2 });
        assert!(
            matches!(r_bdel.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 5),
            "B1 ({codec:?}): block delete MUST commit, got {r_bdel:?}"
        );

        // 7. Concurrent edit by Bob (LSN 6) + Alice concurrent mixed insert+delete (LSN 7)!
        let b_bob = eng_b
            .transact(
                LocalOrigin {
                    doc_id: scope.doc_id,
                    account_id: bob.actor_id,
                    peer: bob.bound_peer,
                    action_group: Uuid::from_u128(0xB1B1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: String::from("Bob:"),
                },
            )
            .unwrap();
        let o_bob = OfferMetadata::from_parts(
            b_bob.op_id,
            b_bob.peer,
            b_bob.base.clone(),
            serde_json::to_vec(&b_bob.intent).unwrap(),
            b_bob.raw.len(),
            Digest(maktab_crypto::sha256(&b_bob.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(1);
        assert!(matches!(
            room.handle_client_offer(bob.session_id, &o_bob, &b_bob.raw, 1, &OsRandom)
                .first(),
            Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 6
        ));

        let (_b_mix, _, r_mix) = commit_a(
            &mut room,
            Intent::Compound(vec![
                Intent::TextDelete {
                    target: p1,
                    pos: 0,
                    len: 2,
                },
                Intent::TextInsert {
                    target: p1,
                    pos: 0,
                    text: String::from("Hi"),
                },
            ]),
        );
        assert!(
            matches!(r_mix.first(), Some(RoomOutbound::Control(FrameBody::Ack(a))) if a.lsn == 7),
            "B1 ({codec:?}): concurrent mixed insert+delete MUST commit, got {r_mix:?}"
        );
        let proj = room.project().unwrap();
        assert!(!proj.nodes.contains_key(&p2));
        assert!(!proj.metadata.contains_key("m1"));
        let txt = proj.plain_text(p1).unwrap();
        assert!(txt.contains("Bob:"), "expected Bob: in {txt:?}");
        assert!(
            txt.contains("Hi") && txt.contains("llo"),
            "expected Hi + llo in {txt:?}"
        );
    }
}

#[test]
fn d10_stale_epoch_hello_after_corrupt_checkpoint_fallback_points_reset_at_verified_fallback_both_engines(
) {
    for (seed, codec) in [(610u128, Codec::LoroV1), (611u128, Codec::YrsV1)] {
        let sc = test_scope(seed);
        let key = test_key(sc.region);
        let manifest = Digest([0xDA; 32]);
        let caps = EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: true,
        };
        let mut wal = InMemoryRoomWalStore::new(1_000);
        let blobs = InMemoryCheckpointBlobStore::new();

        let mut eng = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(1),
                manifest,
            },
            caps,
        )
        .unwrap();
        let cp0 = eng.checkpoint(Cut::Full).unwrap();
        let cp0_rec = upload_and_verify_checkpoint(
            &blobs,
            &key,
            &OsRandom,
            sc,
            Uuid::from_u128(0xDA00 + seed),
            0,
            &cp0,
            BTreeMap::new(),
            CheckpointCutKind::Full,
        )
        .unwrap();
        wal.create_room(
            RoomRow {
                scope: sc,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp0_rec.checkpoint_id),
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
            sc,
            Uuid::from_u128(0x9D10 + seed),
            wal.clone(),
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            key.clone(),
            caps,
        )
        .unwrap();
        let (verified_e2_cp_id, verified_e2_lsn, base_e2_cp) = if codec == Codec::LoroV1 {
            let sess = make_session(sc, 1, 1, 10, DocumentRole::Editor);
            let _ = room.handle_hello(
                sess.clone(),
                1,
                &HelloPayload {
                    codec,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(10),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
            );
            let mut c_eng = open_engine(
                EngineConfig {
                    doc_id: sc.doc_id,
                    codec,
                    schema: COLLAB_SCHEMA_VERSION,
                    epoch: 1,
                    peer: PeerId(10),
                    manifest,
                },
                caps,
            )
            .unwrap();
            let b1 = c_eng
                .transact(
                    LocalOrigin {
                        doc_id: sc.doc_id,
                        account_id: sess.actor_id,
                        peer: PeerId(10),
                        action_group: Uuid::from_u128(1),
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
            let _ = room.handle_client_offer(sess.session_id, &o1, &b1.raw, 1, &OsRandom);

            // Transition to shallow epoch 2 -> verified cp_e2_1 at LSN 1.
            let cut_frontier = room.stamp().frontier;
            let shallow_res = room
                .compact_shallow(&OsRandom, cut_frontier)
                .expect("shallow epoch 2");
            let shallow_cp = maktab_server::collab::load_and_verify_checkpoint(
                &blobs,
                &key,
                sc,
                &shallow_res.shallow_checkpoint,
                codec,
                manifest,
                caps,
            )
            .unwrap();
            (
                shallow_res.shallow_checkpoint.checkpoint_id,
                shallow_res.shallow_checkpoint.at_lsn,
                shallow_cp,
            )
        } else {
            // Yrs intentionally rejects Cut::Shallow; seed a real epoch-2 room with verified
            // checkpoint `cp_e2_1`, then full-compact to `cp_e2_2` and corrupt `cp_e2_2`.
            let mut gen_e2 = open_engine(
                EngineConfig {
                    doc_id: sc.doc_id,
                    codec,
                    schema: COLLAB_SCHEMA_VERSION,
                    epoch: 2,
                    peer: PeerId(1),
                    manifest,
                },
                caps,
            )
            .unwrap();
            let cp_e2 = gen_e2.checkpoint(Cut::Full).unwrap();
            let cp_e2_rec = upload_and_verify_checkpoint(
                &blobs,
                &key,
                &OsRandom,
                sc,
                Uuid::from_u128(0xD10E_2000 + seed),
                0,
                &cp_e2,
                BTreeMap::new(),
                CheckpointCutKind::Full,
            )
            .unwrap();
            let wal_e2 = InMemoryRoomWalStore::new(1_000);
            wal_e2
                .create_room(
                    RoomRow {
                        scope: sc,
                        codec,
                        schema: COLLAB_SCHEMA_VERSION,
                        epoch: 2,
                        head_lsn: 0,
                        floor_lsn: 0,
                        checkpoint_id: Some(cp_e2_rec.checkpoint_id),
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
                    cp_e2_rec.clone(),
                )
                .unwrap();
            wal = wal_e2;
            room = RoomActor::open(
                sc,
                Uuid::from_u128(0xD10A_2000 + seed),
                wal.clone(),
                blobs.clone(),
                TestRoomPolicyGuard::permissive(),
                key.clone(),
                caps,
            )
            .unwrap();
            (cp_e2_rec.checkpoint_id, cp_e2_rec.at_lsn, cp_e2)
        };

        // Commit an edit on epoch 2, then full-compact to cp_e2_2.
        let sess2 = make_session(sc, 2, 2, 20, DocumentRole::Editor);
        let _ = room.handle_hello(
            sess2.clone(),
            2,
            &HelloPayload {
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                peer: PeerId(20),
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            },
        );
        let mut c2 = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 2,
                peer: PeerId(20),
                manifest,
            },
            caps,
        )
        .unwrap();
        c2.restore(&base_e2_cp).unwrap();
        let b2 = c2
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sess2.actor_id,
                    peer: PeerId(20),
                    action_group: Uuid::from_u128(2),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                Intent::SetMetadata {
                    key: String::from("k2"),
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
        .with_peer_counter(1);
        let _ = room.handle_client_offer(sess2.session_id, &o2, &b2.raw, 1, &OsRandom);

        let full_res = room
            .compact_full(
                &OsRandom,
                CompactionConfig {
                    batch_threshold: 1,
                    tail_bytes_threshold: 1,
                    prune_covered_hot_rows: false,
                },
            )
            .expect("full compaction on epoch 2");
        let corrupt_cp_id = full_res.checkpoint.checkpoint_id;
        let corrupt_handle = full_res.checkpoint.blob_handle.clone();

        // Corrupt the latest epoch-2 checkpoint blob and reopen -> falls back to `verified_e2_cp_id`!
        blobs.corrupt_blob(&corrupt_handle);
        wal.advance_clock_ms(20_000);
        let mut recovered = RoomActor::open(
            sc,
            Uuid::from_u128(0x9D11 + seed),
            wal,
            blobs,
            TestRoomPolicyGuard::permissive(),
            key,
            caps,
        )
        .expect("reopen via verified fallback");
        assert!(recovered.recovered_from_fallback());

        // Stale epoch-1 client sends HELLO -> RESET MUST point at `verified_e2_cp_id` (NOT `corrupt_cp_id`)!
        let stale_sess = make_session(sc, 3, 3, 30, DocumentRole::Editor);
        let replies = recovered.handle_hello(
            stale_sess,
            1,
            &HelloPayload {
                codec,
                schema: COLLAB_SCHEMA_VERSION,
                peer: PeerId(30),
                vector: Vec::new(),
                frontier: Vec::new(),
                last_lsn: 0,
                generation: 1,
                capabilities: 1,
            },
        );
        let reset = replies
            .iter()
            .find_map(|o| match o {
                RoomOutbound::Control(FrameBody::Reset(r)) => Some(r),
                _ => None,
            })
            .expect("stale epoch HELLO must return RESET");
        assert_ne!(
            reset.checkpoint_id, corrupt_cp_id,
            "D10 ({codec:?}): RESET must NEVER point at the known-corrupt checkpoint!"
        );
        assert_eq!(
            reset.checkpoint_id, verified_e2_cp_id,
            "D10 ({codec:?}): RESET must point at active_checkpoint_record.checkpoint_id"
        );
        assert_eq!(
            reset.floor_lsn, verified_e2_lsn,
            "D10 ({codec:?}): RESET floor_lsn must match active_checkpoint_record.at_lsn"
        );
    }
}

#[test]
fn d5_server_rejects_offer_exceeding_server_broadcast_cbor_budget_before_wal_commit() {
    let sc = test_scope(615);
    let key = test_key(sc.region);
    let manifest = Digest([0xD5; 32]);
    let caps = EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: false,
    };
    let wal = InMemoryRoomWalStore::new(1_000);
    let blobs = InMemoryCheckpointBlobStore::new();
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
    let cp0 = eng.checkpoint(Cut::Full).unwrap();
    let cp0_rec = upload_and_verify_checkpoint(
        &blobs,
        &key,
        &OsRandom,
        sc,
        Uuid::from_u128(0xD500),
        0,
        &cp0,
        BTreeMap::new(),
        CheckpointCutKind::Full,
    )
    .unwrap();
    wal.create_room(
        RoomRow {
            scope: sc,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            head_lsn: 0,
            floor_lsn: 0,
            checkpoint_id: Some(cp0_rec.checkpoint_id),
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
        sc,
        Uuid::from_u128(0x9D15),
        wal.clone(),
        blobs,
        TestRoomPolicyGuard::permissive(),
        key,
        caps,
    )
    .unwrap();
    let sess = make_session(sc, 1, 1, 15, DocumentRole::Editor);
    let _ = room.handle_hello(
        sess.clone(),
        1,
        &HelloPayload {
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            peer: PeerId(15),
            vector: Vec::new(),
            frontier: Vec::new(),
            last_lsn: 0,
            generation: 1,
            capabilities: 1,
        },
    );
    let mut c_eng = open_engine(
        EngineConfig {
            doc_id: sc.doc_id,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(15),
            manifest,
        },
        caps,
    )
    .unwrap();
    // Construct a SetMetadata value whose client-form OFFER CBOR fits in 65536 bytes,
    // but whose server-broadcast OFFER CBOR (once actor + lsn are added) EXCEEDS 65536 bytes!
    let mut val_len = 65_200usize;
    let (batch, offer) = loop {
        let intent = Intent::SetMetadata {
            key: String::from("near_limit"),
            value: Some("a".repeat(val_len)),
        };
        let mut probe = open_engine(
            EngineConfig {
                doc_id: sc.doc_id,
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                peer: PeerId(15),
                manifest,
            },
            caps,
        )
        .unwrap();
        let b = probe
            .transact(
                LocalOrigin {
                    doc_id: sc.doc_id,
                    account_id: sess.actor_id,
                    peer: PeerId(15),
                    action_group: Uuid::from_u128(1),
                    source: ActionSource::UserEdit,
                    role: DocumentRole::Editor,
                },
                intent,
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
        .with_peer_counter(1);
        let client_enc = encode_frame(sc.doc_id, 1, 2, &FrameBody::Offer(o.clone()));
        let mut srv_o = o.clone();
        srv_o.actor = Some(sess.actor_id);
        srv_o.lsn = Some(1);
        let srv_enc = encode_frame(sc.doc_id, 1, 2, &FrameBody::Offer(srv_o));
        if client_enc.is_ok() && srv_enc.is_err() {
            let _ = c_eng.import(&b.raw);
            break (b, o);
        }
        if client_enc.is_ok() {
            val_len += 8;
        } else {
            val_len -= 4;
        }
    };

    let res = room.handle_client_offer(sess.session_id, &offer, &batch.raw, 1, &OsRandom);
    assert!(
        matches!(
            res.first(),
            Some(RoomOutbound::Control(FrameBody::Error(e))) if e.code == WireErrorCode::BudgetExceeded
        ),
        "D5: server MUST reject offer that exceeds server-broadcast CBOR budget before WAL commit, got {res:?}"
    );
    assert_eq!(
        room.room().head_lsn,
        0,
        "D5: rejected oversized offer must write ZERO WAL rows!"
    );
}
