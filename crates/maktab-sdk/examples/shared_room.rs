//! Local two-writer fixture. Only the loopback test host speaks to this process over stdio.
use maktab_collab::{
    engine::{EngineCapabilities, EngineConfig},
    open_engine,
};
use maktab_crypto::OsRandom;
use maktab_protocol::{
    collab::{Codec, Cut, Digest, PeerId, COLLAB_SCHEMA_VERSION},
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_server::collab::{
    upload_and_verify_checkpoint, AuthSessionRef, AuthenticatedSession, CheckpointCutKind,
    CollabSocketSession, InMemoryCheckpointBlobStore, InMemoryRoomWalStore, RoomActor,
    RoomCipherKey, RoomRow, RoomScope, RoomWalStore, TestRoomPolicyGuard, WsMessage,
};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
};
use uuid::Uuid;
fn caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: false,
        yrs_enabled: true,
    }
}
fn main() {
    if std::env::var("MAKTAB_LOCAL_SHARED").as_deref() != Ok("1") {
        return;
    }

    let codec = Codec::YrsV1;
    let region = HomeRegion::MeKsa;
    let doc_id = DocumentId(Uuid::from_u128(0xf000_0000_0001_0002));
    let room_scope = RoomScope {
        tenant_id: TenantId(Uuid::from_u128(0x1000_0000 + 1)),
        workspace_id: WorkspaceId(Uuid::from_u128(0x2000_0000 + 1)),
        region,
        doc_id,
    };
    let manifest = Digest([0x5b; 32]);
    let room_key = RoomCipherKey::new(region, KeyId(Uuid::from_u128(0x3000_0000 + 1)), [0x6C; 32]);
    let blobs = InMemoryCheckpointBlobStore::new();
    let mut gen_eng = open_engine(
        EngineConfig {
            doc_id,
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
    let cp0_rec = upload_and_verify_checkpoint(
        &blobs,
        &room_key,
        &OsRandom,
        room_scope,
        Uuid::from_u128(0x4000_0000 + 1),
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
        room_scope,
        Uuid::from_u128(0x5000_0000 + 1),
        wal,
        blobs,
        TestRoomPolicyGuard::permissive(),
        room_key,
        caps(),
    )
    .unwrap();

    let mut sockets = BTreeMap::<u64, CollabSocketSession>::new();
    let mut serial = 100u128;
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let (id, kind, data): (u64, String, Vec<u8>) = serde_json::from_str(&line).unwrap();
        if !(2..=3).contains(&id) {
            continue;
        }
        serial += 1;
        let mut replies = vec![];
        match kind.as_str() {
            "open" | "close" => {
                if let Some(old) = sockets.remove(&id) {
                    room.disconnect_subscriber(old.session().session_id);
                }
                if kind == "open" {
                    sockets.insert(
                        id,
                        CollabSocketSession::new(
                            AuthenticatedSession {
                                session_id: Uuid::from_u128(serial),
                                scope: room_scope,
                                request_region: region,
                                actor_id: ActorId(Uuid::from_u128(id.into())),
                                role: DocumentRole::Editor,
                                bound_peer: PeerId(id),
                                acl_generation: 1,
                                restore_generation: Uuid::nil(),
                                expires_at_ms: None,
                                auth_session: AuthSessionRef::WebSession(Uuid::from_u128(
                                    id.into(),
                                )),
                                tile_only: false,
                                revoked: false,
                            },
                            serial as u64,
                        ),
                    );
                }
            }
            "frame" => {
                if let Some(sock) = sockets.get_mut(&id) {
                    replies = sock.on_message(
                        WsMessage::Binary(data),
                        serial as u64,
                        &mut room,
                        &OsRandom,
                    );
                }
            }
            _ => continue,
        }
        for (&writer, sock) in &mut sockets {
            let queued = sock.flush_room_queue(&mut room);
            let direct = if writer == id {
                std::mem::take(&mut replies)
            } else {
                vec![]
            };
            for msg in direct.into_iter().chain(queued) {
                let bytes = match msg {
                    WsMessage::Binary(b) => Some(b),
                    WsMessage::Close => None,
                    WsMessage::Text(_) => continue,
                };
                writeln!(out, "{}", serde_json::to_string(&(writer, bytes)).unwrap()).unwrap();
            }
        }
        out.flush().unwrap();
    }
}
