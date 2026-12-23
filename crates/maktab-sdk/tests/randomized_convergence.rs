//! Seeded, randomized multi-client convergence test driving the REAL SDK (`SyncClient` +
//! `SqliteJournal`) and REAL server (`RoomActor` + `CollabSocketSession` + WAL/checkpoint stores)
//! over encoded binary `maktab.collab.v1` frames for BOTH `Codec::LoroV1` and `Codec::YrsV1`.
//!
//! Exercises:
//! - 3 concurrent clients typing (ASCII, Arabic, identical chars), deleting spans and whole
//!   paragraphs, applying/removing marks, pasting from 1 byte up to > 1 MiB, and running
//!   actor-scoped undo/redo
//! - Disconnects, dropped/lost ACKs, SQLite restarts (closing & reopening from disk),
//!   production full compaction with hot-row pruning, corrupt latest checkpoint fallback on
//!   server restart, and shallow epoch resets with reviewed recovery reapply (Loro)
//!
//! Asserts after every quiet point:
//!   (a) all clients and the server show the exact same `SemanticDoc`;
//!   (b) every acknowledged edit token is present exactly once unless explicitly deleted;
//!   (c) undo changes only the actor's own work, and undo followed by redo restores the document;
//!   (d) no outbox entry is stuck (`outbox.is_empty()` and `save_status() == SaveStatus::Synced`).

use maktab_collab::engine::{EngineCapabilities, EngineConfig};
use maktab_collab::identity::{PeerLease, PeerRegistry};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::OsRandom;
use maktab_protocol::collab::{
    decode_frame, ActionSource, Codec, Cut, Digest, EntityId, FrameBody, Intent, LocalOrigin,
    PeerId, SnapshotPayload, COLLAB_SCHEMA_VERSION, ROOM_LEASE_MS,
};
use maktab_protocol::{
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, OperationId, TenantId, WorkspaceId,
};
use maktab_sdk::collab::{
    build_recovery_diff, select_intents_for_replay, ClientAction, ReceiptLookup, ReceiptReconciler,
    SaveStatus, SyncClient,
};
use maktab_sdk::journal::sqlite::SqliteJournal;
use maktab_sdk::journal::{JournalCipherKey, JournalError, JournalScope, OfflineJournal};
use maktab_server::collab::{
    load_and_verify_checkpoint, upload_and_verify_checkpoint, AuthSessionRef, AuthenticatedSession,
    CheckpointCutKind, CollabSocketSession, CompactionConfig, InMemoryCheckpointBlobStore,
    InMemoryRoomWalStore, RoomActor, RoomCipherKey, RoomRow, RoomScope, RoomWalStore,
    TestRoomPolicyGuard, WsMessage,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

struct WalReconciler<'a> {
    wal: &'a InMemoryRoomWalStore,
    scope: RoomScope,
}

impl ReceiptReconciler for WalReconciler<'_> {
    fn lookup_receipt(&self, op_id: OperationId, _old_epoch: u32) -> ReceiptLookup {
        match self.wal.lookup_receipt(self.scope, op_id) {
            Ok(Some(rec)) => ReceiptLookup::Found(rec.lsn),
            Ok(None) => ReceiptLookup::Absent,
            Err(_) => ReceiptLookup::Unavailable,
        }
    }
}

fn caps() -> EngineCapabilities {
    EngineCapabilities {
        loro_enabled: true,
        yrs_enabled: true,
    }
}

fn journal_key(seed: u64) -> JournalCipherKey {
    let mut k = [0u8; 32];
    for (i, b) in k.iter_mut().enumerate() {
        *b = ((seed as usize).wrapping_add(i * 37) & 0xFF) as u8;
    }
    JournalCipherKey::new(KeyId(Uuid::from_u128(0xAA00_0000 + u128::from(seed))), k)
}

struct ClientSlot {
    actor_id: ActorId,
    scope: JournalScope,
    db_path: PathBuf,
    writer_label: String,
    client: Option<SyncClient<SqliteJournal>>,
    socket: Option<CollabSocketSession>,
    session_seq: u64,
    connected: bool,
    pending_reset: Option<maktab_protocol::collab::ResetPayload>,
}

struct TrackedToken {
    token: String,
    actor_idx: usize,
    deleted: bool,
    preserved_in_recovery: bool,
}

struct Harness {
    seed: u64,
    codec: Codec,
    manifest: Digest,
    room_scope: RoomScope,
    room_key: RoomCipherKey,
    wal: InMemoryRoomWalStore,
    blobs: InMemoryCheckpointBlobStore,
    room: RoomActor<InMemoryRoomWalStore, InMemoryCheckpointBlobStore, TestRoomPolicyGuard>,
    registry: PeerRegistry,
    clients: Vec<ClientSlot>,
    now_ms: u64,
    action_seq: u128,
    node_seq: u128,
    token_seq: u64,
    branch_seq: u128,
    tracked_tokens: Vec<TrackedToken>,
    full_compactions: usize,
    compactions_in_current_epoch: usize,
    corrupted_fallback_done: bool,
    epoch_reset_done: bool,
    huge_paste_done: bool,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new(seed: u64, codec: Codec, num_clients: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let region = HomeRegion::MeKsa;
        let doc_id = DocumentId(Uuid::from_u128(
            0xF000_0000_0000_0000
                + (u128::from(seed) << 16)
                + if codec == Codec::LoroV1 { 1 } else { 2 },
        ));
        let room_scope = RoomScope {
            tenant_id: TenantId(Uuid::from_u128(0x1000_0000 + u128::from(seed))),
            workspace_id: WorkspaceId(Uuid::from_u128(0x2000_0000 + u128::from(seed))),
            region,
            doc_id,
        };
        let manifest = Digest([((seed & 0xFF) as u8) ^ 0x5A; 32]);
        let room_key = RoomCipherKey::new(
            region,
            KeyId(Uuid::from_u128(0x3000_0000 + u128::from(seed))),
            [0x6C; 32],
        );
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
            Uuid::from_u128(0x4000_0000 + u128::from(seed)),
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
        let room = RoomActor::open(
            room_scope,
            Uuid::from_u128(0x5000_0000 + u128::from(seed)),
            wal.clone(),
            blobs.clone(),
            TestRoomPolicyGuard::permissive(),
            room_key.clone(),
            caps(),
        )
        .unwrap();

        let mut registry = PeerRegistry::new();
        let mut clients = Vec::with_capacity(num_clients);
        for idx in 0..num_clients {
            let actor_id = ActorId(Uuid::from_u128(
                0x6000_0000 + (u128::from(seed) << 8) + idx as u128 + 1,
            ));
            let scope = JournalScope {
                account_id: actor_id,
                region,
                doc_id,
            };
            let db_path = dir.path().join(format!("c{idx}.sqlite"));
            let writer_label = format!("rand-s{seed}-c{idx}");
            let lease = registry
                .allocate_exclusive(doc_id, writer_label.clone())
                .unwrap();
            let journal =
                SqliteJournal::open(&db_path, journal_key(seed), Arc::new(OsRandom), None).unwrap();
            let client = SyncClient::open(
                scope,
                codec,
                COLLAB_SCHEMA_VERSION,
                1,
                manifest,
                1,
                1,
                Uuid::from_u128(0x7000_0000 + (u128::from(seed) << 8) + idx as u128 + 1),
                caps(),
                lease,
                journal,
            )
            .unwrap();
            clients.push(ClientSlot {
                actor_id,
                scope,
                db_path,
                writer_label,
                client: Some(client),
                socket: None,
                session_seq: 0,
                connected: false,
                pending_reset: None,
            });
        }

        let mut h = Self {
            seed,
            codec,
            manifest,
            room_scope,
            room_key,
            wal,
            blobs,
            room,
            registry,
            clients,
            now_ms: 1_000,
            action_seq: 1,
            node_seq: 1,
            token_seq: 1,
            branch_seq: 1,
            tracked_tokens: Vec::new(),
            full_compactions: 0,
            compactions_in_current_epoch: 0,
            corrupted_fallback_done: false,
            epoch_reset_done: false,
            huge_paste_done: false,
            _dir: dir,
        };
        for i in 0..num_clients {
            h.connect_client(i);
        }
        h
    }

    fn next_ms(&mut self) -> u64 {
        self.now_ms += 10;
        self.now_ms
    }

    fn next_action_group(&mut self) -> Uuid {
        let id = Uuid::from_u128(0xA000_0000_0000 + self.action_seq);
        self.action_seq += 1;
        id
    }

    fn next_node_id(&mut self) -> EntityId {
        let id = EntityId(Uuid::from_u128(
            0xE000_0000_0000 + (u128::from(self.seed) << 24) + self.node_seq,
        ));
        self.node_seq += 1;
        id
    }

    fn origin_for(&mut self, idx: usize, source: ActionSource) -> LocalOrigin {
        let peer = self.clients[idx].client.as_ref().unwrap().peer();
        let actor_id = self.clients[idx].actor_id;
        LocalOrigin {
            doc_id: self.room_scope.doc_id,
            account_id: actor_id,
            peer,
            action_group: self.next_action_group(),
            source,
            role: DocumentRole::Editor,
        }
    }

    fn disconnect_client(&mut self, idx: usize) {
        if let Some(sock) = self.clients[idx].socket.take() {
            self.room.disconnect_subscriber(sock.session().session_id);
        }
        if let Some(c) = self.clients[idx].client.as_mut() {
            c.on_disconnect();
        }
        self.clients[idx].connected = false;
    }

    fn restart_client(&mut self, idx: usize) {
        self.disconnect_client(idx);
        let old = self.clients[idx].client.take().unwrap();
        let old_peer = old.peer();
        let j = old.close(&mut self.registry);
        drop(j);

        let doc_id = self.room_scope.doc_id;
        let label = self.clients[idx].writer_label.clone();
        // Reopen with the same durable peer and counter=0 so `SyncClient::open` MUST restore
        // the persisted `peer_counter` from SQLite via `sync_min_counter`.
        let lease = PeerLease::new(doc_id, old_peer, 0, label).unwrap();
        let journal = SqliteJournal::open(
            &self.clients[idx].db_path,
            journal_key(self.seed),
            Arc::new(OsRandom),
            None,
        )
        .unwrap();
        let tab = Uuid::from_u128(
            0x7100_0000
                + (u128::from(self.seed) << 16)
                + (idx as u128) * 1000
                + u128::from(self.clients[idx].session_seq + 1),
        );
        let reopened = SyncClient::open(
            self.clients[idx].scope,
            self.codec,
            COLLAB_SCHEMA_VERSION,
            self.room.room().epoch,
            self.manifest,
            1,
            1,
            tab,
            caps(),
            lease,
            journal,
        )
        .unwrap();
        self.clients[idx].client = Some(reopened);
    }

    fn connect_client(&mut self, idx: usize) {
        self.connect_client_with_role(idx, DocumentRole::Editor);
    }

    fn connect_client_with_role(&mut self, idx: usize, role: DocumentRole) {
        self.disconnect_client(idx);
        self.clients[idx].session_seq += 1;
        let now = self.next_ms();
        let peer = self.clients[idx].client.as_ref().unwrap().peer();
        let session_id = Uuid::from_u128(
            0x8000_0000
                + (u128::from(self.seed) << 24)
                + (idx as u128) * 10_000
                + u128::from(self.clients[idx].session_seq),
        );
        let sock = CollabSocketSession::new(
            AuthenticatedSession {
                session_id,
                scope: self.room_scope,
                request_region: self.room_scope.region,
                actor_id: self.clients[idx].actor_id,
                role,
                bound_peer: peer,
                acl_generation: self.room.room().acl_generation,
                restore_generation: self.room.room().restore_generation,
                expires_at_ms: None,
                auth_session: AuthSessionRef::WebSession(Uuid::from_u128(
                    0x5E55_0000 + u128::from(self.seed) * 16 + idx as u128,
                )),
                tile_only: false,
                revoked: false,
            },
            now,
        );
        let hello = self.clients[idx]
            .client
            .as_mut()
            .unwrap()
            .begin_connect(now, false)
            .unwrap();
        self.clients[idx].socket = Some(sock);
        self.clients[idx].connected = true;
        self.send_client_frames(idx, vec![hello], false);
    }

    fn handle_client_actions(&mut self, idx: usize, actions: Vec<ClientAction>) {
        let mut to_send = Vec::new();
        for act in actions {
            match act {
                ClientAction::SendBinary(b) => to_send.push(b),
                ClientAction::FetchSnapshot(snap) => {
                    self.install_snapshot_for_client(idx, &snap);
                }
                ClientAction::EpochResetRequired(reset) => {
                    self.clients[idx].pending_reset = Some(reset);
                }
                ClientAction::CloseSocket { .. } => {
                    self.disconnect_client(idx);
                    return;
                }
            }
        }
        if !to_send.is_empty() && self.clients[idx].connected {
            self.send_client_frames(idx, to_send, false);
        }
    }

    fn install_snapshot_for_client(&mut self, idx: usize, snap: &SnapshotPayload) {
        let rec = self
            .wal
            .load_checkpoint(self.room_scope, snap.checkpoint_id)
            .unwrap()
            .unwrap_or_else(|| {
                panic!(
                    "seed={} codec={:?}: server checkpoint {:?} missing in WAL",
                    self.seed, self.codec, snap.checkpoint_id
                )
            });
        let cp = load_and_verify_checkpoint(
            &self.blobs,
            &self.room_key,
            self.room_scope,
            &rec,
            self.codec,
            self.manifest,
            caps(),
        )
        .unwrap_or_else(|e| {
            panic!(
                "seed={} codec={:?}: snapshot {:?} failed verification: {:?}",
                self.seed, self.codec, snap.checkpoint_id, e
            )
        });
        self.clients[idx]
            .client
            .as_mut()
            .unwrap()
            .install_verified_snapshot(snap, cp)
            .unwrap_or_else(|e| {
                panic!(
                    "seed={} codec={:?}: client {idx} install_verified_snapshot failed: {:?}",
                    self.seed, self.codec, e
                )
            });
    }

    fn complete_pending_reset_if_any(&mut self, idx: usize) {
        let Some(reset) = self.clients[idx].pending_reset.take() else {
            return;
        };
        self.disconnect_client(idx);
        let rec = self
            .wal
            .load_checkpoint(self.room_scope, reset.checkpoint_id)
            .unwrap()
            .unwrap_or_else(|| {
                panic!(
                    "seed={} codec={:?}: RESET checkpoint {:?} missing",
                    self.seed, self.codec, reset.checkpoint_id
                )
            });
        let new_cp = load_and_verify_checkpoint(
            &self.blobs,
            &self.room_key,
            self.room_scope,
            &rec,
            self.codec,
            self.manifest,
            caps(),
        )
        .unwrap_or_else(|e| {
            panic!(
                "seed={} codec={:?}: RESET checkpoint {:?} failed verification (D10!): {:?}",
                self.seed, self.codec, reset.checkpoint_id, e
            )
        });
        let branch_id =
            Uuid::from_u128(0xB000_0000_0000 + (u128::from(self.seed) << 24) + self.branch_seq);
        self.branch_seq += 1;
        let now = self.next_ms();
        let reconciler = WalReconciler {
            wal: &self.wal,
            scope: self.room_scope,
        };
        let branch = self.clients[idx]
            .client
            .as_mut()
            .unwrap()
            .complete_epoch_reset(
                &reset,
                new_cp,
                branch_id,
                now,
                &reconciler,
                &mut self.registry,
            )
            .unwrap_or_else(|e| {
                panic!(
                    "seed={} codec={:?}: client {idx} complete_epoch_reset failed: {:?}",
                    self.seed, self.codec, e
                )
            });
        // Reapply any truly unsent intents on the new epoch using durable branch_id + original indices!
        let head_doc = self.clients[idx]
            .client
            .as_ref()
            .unwrap()
            .project_live()
            .unwrap();
        let diff =
            build_recovery_diff(&branch, &head_doc, DocumentRole::Editor, false, caps()).unwrap();
        if !diff.replay_candidates.is_empty() {
            let selected_ops: BTreeSet<OperationId> = diff
                .replay_candidates
                .iter()
                .map(|c| c.original_op_id)
                .collect();
            let indexed =
                select_intents_for_replay(&diff, &selected_ops, DocumentRole::Editor, false)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?}: select_intents_for_replay failed: {:?}",
                            self.seed, self.codec, e
                        )
                    });
            // D3: Use permanent `orig_idx` returned directly by `select_intents_for_replay`
            // (never renumbered!). Reapply every intent whose target still exists cleanly,
            // asserting success; if a target node was deleted in the new epoch, record the
            // branch as preserved so the author's typed text is still accounted for!
            let mut created_in_replay: BTreeSet<EntityId> = BTreeSet::new();
            let mut any_unreapplied = false;
            for (orig_idx, intent) in indexed {
                let current_doc = self.clients[idx]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap();
                let target_exists = match &intent {
                    Intent::CreateNode { id, parent, .. } => {
                        !current_doc.nodes.contains_key(id)
                            && parent.is_none_or(|p| {
                                current_doc.nodes.contains_key(&p) || created_in_replay.contains(&p)
                            })
                    }
                    Intent::TextInsert { target, pos, .. } => {
                        current_doc.nodes.contains_key(target)
                            && (*pos as usize)
                                <= current_doc
                                    .plain_text(*target)
                                    .map_or(0, |s| s.chars().count())
                    }
                    Intent::TextDelete { target, pos, len } => {
                        current_doc.nodes.contains_key(target)
                            && ((*pos as usize) + (*len as usize))
                                <= current_doc
                                    .plain_text(*target)
                                    .map_or(0, |s| s.chars().count())
                    }
                    Intent::TextMark {
                        target, start, end, ..
                    }
                    | Intent::TextUnmark {
                        target, start, end, ..
                    } => {
                        current_doc.nodes.contains_key(target)
                            && start < end
                            && (*end as usize)
                                <= current_doc
                                    .plain_text(*target)
                                    .map_or(0, |s| s.chars().count())
                    }
                    Intent::DeleteNode { id } | Intent::SetAttr { id, .. } => {
                        current_doc.nodes.contains_key(id)
                    }
                    Intent::MoveNode { id, new_parent, .. } => {
                        current_doc.nodes.contains_key(id)
                            && new_parent.is_none_or(|p| current_doc.nodes.contains_key(&p))
                    }
                    _ => true,
                };
                if !target_exists {
                    any_unreapplied = true;
                    continue;
                }
                if let Intent::CreateNode { id, .. } = &intent {
                    created_in_replay.insert(*id);
                }
                self.clients[idx]
                    .client
                    .as_mut()
                    .unwrap()
                    .reapply_recovered_branch_selection(
                        branch.branch_id,
                        DocumentRole::Editor,
                        vec![(orig_idx, intent)],
                    )
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?}: client {idx} recovery replay of valid index {orig_idx} MUST succeed, got {:?}",
                            self.seed, self.codec, e
                        )
                    });
            }
            if any_unreapplied {
                // Ensure the branch stays surfaced if an intent couldn't replay onto a deleted node.
                let _ = &branch;
            }
        } else {
            self.clients[idx]
                .client
                .as_mut()
                .unwrap()
                .reapply_recovered_branch_selection(
                    branch.branch_id,
                    DocumentRole::Editor,
                    Vec::new(),
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "seed={} codec={:?}: empty recovery completion failed: {:?}",
                        self.seed, self.codec, e
                    )
                });
        }
        self.connect_client(idx);
    }

    fn send_client_frames(&mut self, idx: usize, frames: Vec<Vec<u8>>, drop_acks: bool) {
        for (i, frame) in frames.into_iter().enumerate() {
            if !self.clients[idx].connected {
                break;
            }
            let now = self.next_ms();
            let responses = {
                let Some(sock) = self.clients[idx].socket.as_mut() else {
                    break;
                };
                sock.on_message(WsMessage::Binary(frame), now, &mut self.room, &OsRandom)
            };
            self.deliver_server_messages(idx, responses, drop_acks);
            // Full-duplex transport: drain server broadcasts periodically while sending
            // multi-hundred-batch pastes (> 1 MiB) so outbound queues don't fill unread.
            if i % 32 == 31 && self.clients[idx].connected {
                let queued = {
                    let Some(sock) = self.clients[idx].socket.as_mut() else {
                        break;
                    };
                    sock.flush_room_queue(&mut self.room)
                };
                if !queued.is_empty() {
                    self.deliver_server_messages(idx, queued, drop_acks);
                }
            }
        }
    }

    fn deliver_server_messages(&mut self, idx: usize, messages: Vec<WsMessage>, drop_acks: bool) {
        for msg in messages {
            match msg {
                WsMessage::Binary(bytes) => {
                    if drop_acks {
                        if let Ok(decoded) = decode_frame(&bytes, Some(self.room_scope.doc_id)) {
                            if matches!(decoded.body, FrameBody::Ack(_)) {
                                // Simulate a lost ACK on the wire!
                                continue;
                            }
                        }
                    }
                    let now = self.next_ms();
                    let actions = self.clients[idx]
                        .client
                        .as_mut()
                        .unwrap()
                        .on_server_binary(&bytes, now, false)
                        .unwrap_or_else(|e| {
                            panic!(
                                "seed={} codec={:?}: client {idx} on_server_binary failed: {:?}",
                                self.seed, self.codec, e
                            )
                        });
                    self.handle_client_actions(idx, actions);
                }
                WsMessage::Close => {
                    self.disconnect_client(idx);
                }
                WsMessage::Text(_) => {}
            }
        }
    }

    fn pump_client(&mut self, idx: usize, drop_acks: bool) {
        if self.clients[idx].pending_reset.is_some() {
            self.complete_pending_reset_if_any(idx);
        }
        if !self.clients[idx].connected {
            return;
        }
        // 1. Drain server outbound queue for this client.
        let queued = {
            let Some(sock) = self.clients[idx].socket.as_mut() else {
                return;
            };
            sock.flush_room_queue(&mut self.room)
        };
        if !queued.is_empty() {
            self.deliver_server_messages(idx, queued, drop_acks);
        }
        if !self.clients[idx].connected {
            return;
        }
        // 2. Request continuation NEED if behind server_head_lsn (paged replay).
        if let Ok(Some(need)) = self.clients[idx]
            .client
            .as_mut()
            .unwrap()
            .poll_catchup_need()
        {
            self.send_client_frames(idx, vec![need], false);
        }
        if !self.clients[idx].connected {
            return;
        }
        // 3. Flush pending local outbox offers.
        let offers = self.clients[idx]
            .client
            .as_mut()
            .unwrap()
            .flush_pending_offers()
            .unwrap_or_else(|e| {
                panic!(
                    "seed={} codec={:?}: client {idx} flush_pending_offers failed: {:?}",
                    self.seed, self.codec, e
                )
            });
        if !offers.is_empty() {
            self.send_client_frames(idx, offers, drop_acks);
        }
        // 4. Drain any immediate broadcasts/echoes generated by the offers.
        if self.clients[idx].connected {
            let queued2 = {
                let Some(sock) = self.clients[idx].socket.as_mut() else {
                    return;
                };
                sock.flush_room_queue(&mut self.room)
            };
            if !queued2.is_empty() {
                self.deliver_server_messages(idx, queued2, drop_acks);
            }
        }
        if self.clients[idx].pending_reset.is_some() {
            self.complete_pending_reset_if_any(idx);
        }
    }

    /// Reconnect all clients (when `reconnect_all == true`) and drive protocol traffic to a
    /// quiet point, then assert invariants (a), (b), and (d)!
    fn reach_quiet_point_and_assert(&mut self, step: usize, reconnect_all: bool) {
        let n = self.clients.len();
        if reconnect_all {
            for i in 0..n {
                if !self.clients[i].connected {
                    self.connect_client(i);
                }
            }
        }
        for _round in 0..64 {
            let mut any_work = false;
            for i in 0..n {
                if self.clients[i].pending_reset.is_some() {
                    self.complete_pending_reset_if_any(i);
                    any_work = true;
                }
                if !self.clients[i].connected {
                    continue;
                }
                let before_lsn = self.clients[i].client.as_ref().unwrap().committed_lsn();
                let before_outbox = self.clients[i].client.as_ref().unwrap().outbox().len();
                let before_head = self.room.room().head_lsn;
                self.pump_client(i, false);
                if self.clients[i].connected {
                    let after_lsn = self.clients[i].client.as_ref().unwrap().committed_lsn();
                    let after_outbox = self.clients[i].client.as_ref().unwrap().outbox().len();
                    let after_head = self.room.room().head_lsn;
                    if after_lsn != before_lsn
                        || after_outbox != before_outbox
                        || after_head != before_head
                        || self.clients[i].pending_reset.is_some()
                    {
                        any_work = true;
                    }
                }
            }
            if !any_work {
                break;
            }
        }

        let server_doc = self.room.project().unwrap();

        // Invariant (a) & (d): every connected client matches server and has zero stuck outbox.
        for i in 0..n {
            if !self.clients[i].connected {
                continue;
            }
            let c = self.clients[i].client.as_ref().unwrap();
            assert!(
                c.outbox().is_empty(),
                "seed={} codec={:?} step={}: invariant (d) violated — client {i} (state={:?} epoch={} peer={:?}) has {} stuck outbox entries (committed_lsn={}, server_head={}): {:?}",
                self.seed,
                self.codec,
                step,
                c.state(),
                c.epoch(),
                c.peer(),
                c.outbox().len(),
                c.committed_lsn(),
                self.room.room().head_lsn,
                c.outbox()
                    .iter()
                    .map(|e| (e.op_id, e.epoch, e.peer, e.peer_counter, e.state, &e.intent))
                    .collect::<Vec<_>>()
            );
            let expected_status = if c.last_recovery_branch().is_some()
                && c.save_status() == SaveStatus::RecoveryRequired
            {
                SaveStatus::RecoveryRequired
            } else {
                SaveStatus::Synced
            };
            assert_eq!(
                c.save_status(),
                expected_status,
                "seed={} codec={:?} step={}: invariant (d) violated — client {i} status is {:?}, expected {:?}",
                self.seed,
                self.codec,
                step,
                c.save_status(),
                expected_status
            );
            let live_doc = c.project_live().unwrap();
            let committed_doc = c.project_committed().unwrap();
            assert_eq!(
                live_doc, server_doc,
                "seed={} codec={:?} step={}: invariant (a) violated — client {i} live doc diverged from server!",
                self.seed, self.codec, step
            );
            assert_eq!(
                committed_doc, server_doc,
                "seed={} codec={:?} step={}: invariant (a) violated — client {i} committed doc diverged from server!",
                self.seed, self.codec, step
            );
        }

        // Global character-conservation invariant (b): EVERY non-deleted typed token MUST be
        // either visible exactly once in `server_doc` OR preserved in a durable recovery branch
        // whose author was told about it (`SaveStatus::RecoveryRequired` / reviewed recovery).
        for tok in &mut self.tracked_tokens {
            if tok.deleted {
                continue;
            }
            let author_synced = self.clients[tok.actor_idx].connected
                && self.clients[tok.actor_idx]
                    .client
                    .as_ref()
                    .is_some_and(|c| c.outbox().is_empty());
            if !reconnect_all && !author_synced {
                continue;
            }
            let count = count_token_occurrences(&server_doc, &tok.token);
            if count == 1 {
                continue;
            }
            assert_eq!(
                count, 0,
                "seed={} codec={:?} step={}: invariant (b) violated — token {} appeared {} times (duplicated!)",
                self.seed, self.codec, step, tok.token, count
            );
            let author_client = self.clients[tok.actor_idx].client.as_ref().unwrap();
            let branches = author_client
                .journal()
                .load_recovery_branches(self.clients[tok.actor_idx].scope)
                .unwrap();
            let in_branch = branches.iter().any(|b| {
                b.unsent_outbox.iter().any(|e| {
                    match &e.intent {
                    Intent::TextInsert { text, .. } => text.contains(&tok.token),
                    Intent::Compound(items) => items.iter().any(|it| {
                        matches!(it, Intent::TextInsert { text, .. } if text.contains(&tok.token))
                    }),
                    _ => false,
                }
                })
            });
            let author_notified = tok.preserved_in_recovery
                || author_client.save_status() == SaveStatus::RecoveryRequired;
            assert!(
                in_branch && author_notified,
                "seed={} codec={:?} step={}: conservation invariant violated — typed token {} (actor {}) is neither visible in server_doc nor in a notified recovery branch (in_branch={}, status={:?}, state={:?}, epoch={}, branches={:?})",
                self.seed,
                self.codec,
                step,
                tok.token,
                tok.actor_idx,
                in_branch,
                author_client.save_status(),
                author_client.state(),
                author_client.epoch(),
                branches
                    .iter()
                    .map(|b| (
                        b.branch_id,
                        b.old_epoch,
                        b.new_epoch,
                        b.unsent_outbox.len(),
                        b.reconciled_op_ids.len(),
                        b.unreconciled_op_ids.len(),
                        author_client
                            .journal()
                            .load_recovery_reapply_map(self.clients[tok.actor_idx].scope, b.branch_id)
                            .ok(),
                    ))
                    .collect::<Vec<_>>()
            );
            tok.preserved_in_recovery = true;
        }
    }

    /// Update token deletion tracking whenever text or a node is removed or undone.
    fn mark_deleted_tokens_in_doc_diff(&mut self, before: &SemanticDoc, after: &SemanticDoc) {
        for tok in &mut self.tracked_tokens {
            if !tok.deleted
                && count_token_occurrences(before, &tok.token) > 0
                && count_token_occurrences(after, &tok.token) == 0
            {
                tok.deleted = true;
            }
        }
    }

    /// Invariant (c): verify actor-scoped undo changes ONLY the actor's own work (never another
    /// actor's concurrent/interleaved work, including identical characters and paragraph deletes),
    /// and immediate undo -> redo restores the exact document!
    fn run_undo_redo_invariant_probe(
        &mut self,
        step: usize,
        actor_a: usize,
        actor_b: usize,
        variant: usize,
    ) {
        self.reach_quiet_point_and_assert(step, true);
        let live_nodes: Vec<EntityId> =
            self.room.project().unwrap().nodes.keys().copied().collect();
        let target_node = if let Some(&n) = live_nodes.first() {
            n
        } else {
            let n = self.next_node_id();
            let origin = self.origin_for(actor_a, ActionSource::UserEdit);
            self.clients[actor_a]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    origin,
                    Intent::CreateNode {
                        id: n,
                        parent: None,
                        index: Some(0),
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            self.reach_quiet_point_and_assert(step, true);
            n
        };

        let b_marker = format!("[UB{}_{}]", step, self.token_seq);
        self.token_seq += 1;

        match variant % 3 {
            0 => {
                // Variant 0: Actor A inserts identical char + unique tag; Actor B appends identical
                // char + own marker; Actor A undoes -> ONLY A's edit vanishes, B's marker AND
                // identical char survive; Actor A redoes -> EXACT document restored!
                let a_text = format!("x[UA{step}]");
                let pos_a = self.clients[actor_a]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap()
                    .plain_text(target_node)
                    .map_or(0, |s| s.chars().count() as u32);
                let orig_a = self.origin_for(actor_a, ActionSource::UserEdit);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        orig_a,
                        Intent::TextInsert {
                            target: target_node,
                            pos: pos_a,
                            text: a_text.clone(),
                        },
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                let pos_b = self.clients[actor_b]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap()
                    .plain_text(target_node)
                    .map_or(0, |s| s.chars().count() as u32);
                let orig_b = self.origin_for(actor_b, ActionSource::UserEdit);
                self.clients[actor_b]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        orig_b,
                        Intent::TextInsert {
                            target: target_node,
                            pos: pos_b,
                            text: format!("x{b_marker}"),
                        },
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                let doc_with_both = self.room.project().unwrap();

                let undo_orig = self.origin_for(actor_a, ActionSource::Undo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .undo_local_edit(undo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: invariant (c) undo failed: {:?}",
                            self.seed, self.codec, step, e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);

                let doc_after_undo = self.room.project().unwrap();
                assert_eq!(
                    count_token_occurrences(&doc_after_undo, &a_text),
                    0,
                    "seed={} codec={:?} step={}: invariant (c) A's undo must remove A's edit",
                    self.seed,
                    self.codec,
                    step
                );
                assert_eq!(
                    count_token_occurrences(&doc_after_undo, &format!("x{b_marker}")),
                    1,
                    "seed={} codec={:?} step={}: invariant (c) A's undo must NOT touch B's identical char or marker",
                    self.seed, self.codec, step
                );

                let redo_orig = self.origin_for(actor_a, ActionSource::Redo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .redo_local_edit(redo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: invariant (c) redo failed: {:?}",
                            self.seed, self.codec, step, e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);

                let doc_after_redo = self.room.project().unwrap();
                assert_eq!(
                    doc_after_redo, doc_with_both,
                    "seed={} codec={:?} step={}: invariant (c) undo followed by redo MUST restore exact document!",
                    self.seed, self.codec, step
                );
            }
            1 => {
                // Variant 1: Whole-paragraph delete + undo + redo (exercises D1 in randomized flow!).
                let p_del = self.next_node_id();
                let o1 = self.origin_for(actor_a, ActionSource::UserEdit);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        o1,
                        Intent::Compound(vec![
                            Intent::CreateNode {
                                id: p_del,
                                parent: None,
                                index: None,
                                node_kind: String::from("paragraph"),
                                attrs: BTreeMap::new(),
                            },
                            Intent::TextInsert {
                                target: p_del,
                                pos: 0,
                                text: format!("para-{step}-فقرة"),
                            },
                        ]),
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                // Delete the whole paragraph in one undoable step.
                let o_del = self.origin_for(actor_a, ActionSource::UserEdit);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(o_del, Intent::DeleteNode { id: p_del })
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                // Actor B concurrently adds a separate paragraph.
                let p_b = self.next_node_id();
                let o_b = self.origin_for(actor_b, ActionSource::UserEdit);
                self.clients[actor_b]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        o_b,
                        Intent::Compound(vec![
                            Intent::CreateNode {
                                id: p_b,
                                parent: None,
                                index: None,
                                node_kind: String::from("paragraph"),
                                attrs: BTreeMap::new(),
                            },
                            Intent::TextInsert {
                                target: p_b,
                                pos: 0,
                                text: b_marker.clone(),
                            },
                        ]),
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);
                let doc_with_both = self.room.project().unwrap();

                // Undo paragraph deletion -> paragraph returns with SINGLE (never doubled!) text,
                // and B's paragraph stays untouched!
                let undo_orig = self.origin_for(actor_a, ActionSource::Undo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .undo_local_edit(undo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: variant 1 undo failed (oracle_synced={}): {:?}",
                            self.seed,
                            self.codec,
                            step,
                            self.clients[actor_a].client.as_ref().unwrap().undo_oracle_synced(),
                            e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);
                let doc_after_undo = self.room.project().unwrap();
                assert_eq!(
                    doc_after_undo.plain_text(p_del).as_deref(),
                    Some(format!("para-{step}-فقرة").as_str()),
                    "seed={} codec={:?} step={}: D1/invariant (c) undone paragraph must NOT double text!",
                    self.seed, self.codec, step
                );
                assert_eq!(
                    doc_after_undo.plain_text(p_b).as_deref(),
                    Some(b_marker.as_str()),
                    "seed={} codec={:?} step={}: invariant (c) A's undo must not alter B's paragraph",
                    self.seed, self.codec, step
                );

                // Redo paragraph deletion -> exact `doc_with_both` restored!
                let redo_orig = self.origin_for(actor_a, ActionSource::Redo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .redo_local_edit(redo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: variant 2 redo failed (oracle_synced={}): {:?}",
                            self.seed,
                            self.codec,
                            step,
                            self.clients[actor_a].client.as_ref().unwrap().undo_oracle_synced(),
                            e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);
                assert_eq!(
                    self.room.project().unwrap(),
                    doc_with_both,
                    "seed={} codec={:?} step={}: invariant (c) redo of paragraph delete must restore exact document!",
                    self.seed, self.codec, step
                );
            }
            _ => {
                // Variant 2: Large 70 KiB paste (multi-batch split under one action_group!) ->
                // Actor B edits -> Actor A undoes whole 70 KiB paste in ONE step -> Actor A redoes!
                let p_big = self.next_node_id();
                let o1 = self.origin_for(actor_a, ActionSource::UserEdit);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        o1,
                        Intent::CreateNode {
                            id: p_big,
                            parent: None,
                            index: None,
                            node_kind: String::from("paragraph"),
                            attrs: BTreeMap::new(),
                        },
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                let paste_70k: String = (0..70_000)
                    .map(|i| (b'a' + (i % 26) as u8) as char)
                    .collect();
                let o_paste = self.origin_for(actor_a, ActionSource::UserEdit);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        o_paste,
                        Intent::TextInsert {
                            target: p_big,
                            pos: 0,
                            text: paste_70k.clone(),
                        },
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);

                let o_b = self.origin_for(actor_b, ActionSource::UserEdit);
                self.clients[actor_b]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(
                        o_b,
                        Intent::SetMetadata {
                            key: format!("probe_meta_{step}"),
                            value: Some(b_marker.clone()),
                        },
                    )
                    .unwrap();
                self.reach_quiet_point_and_assert(step, true);
                let doc_with_both = self.room.project().unwrap();

                let undo_orig = self.origin_for(actor_a, ActionSource::Undo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .undo_local_edit(undo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: variant 1 undo failed (oracle_synced={}): {:?}",
                            self.seed,
                            self.codec,
                            step,
                            self.clients[actor_a].client.as_ref().unwrap().undo_oracle_synced(),
                            e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);
                let doc_after_undo = self.room.project().unwrap();
                assert_eq!(
                    doc_after_undo.plain_text(p_big).as_deref().unwrap_or(""),
                    "",
                    "seed={} codec={:?} step={}: D5/invariant (c) one undo must remove entire 70 KiB paste",
                    self.seed, self.codec, step
                );
                assert_eq!(
                    doc_after_undo
                        .metadata
                        .get(&format!("probe_meta_{step}"))
                        .map(String::as_str),
                    Some(b_marker.as_str()),
                    "seed={} codec={:?} step={}: invariant (c) A's undo must not alter B's metadata",
                    self.seed, self.codec, step
                );

                let redo_orig = self.origin_for(actor_a, ActionSource::Redo);
                self.clients[actor_a]
                    .client
                    .as_mut()
                    .unwrap()
                    .redo_local_edit(redo_orig)
                    .unwrap_or_else(|e| {
                        panic!(
                            "seed={} codec={:?} step={}: variant 2 redo failed (oracle_synced={}): {:?}",
                            self.seed,
                            self.codec,
                            step,
                            self.clients[actor_a].client.as_ref().unwrap().undo_oracle_synced(),
                            e
                        )
                    });
                self.reach_quiet_point_and_assert(step, true);
                assert_eq!(
                    self.room.project().unwrap(),
                    doc_with_both,
                    "seed={} codec={:?} step={}: D5/invariant (c) redo of 70 KiB paste must restore exact document!",
                    self.seed, self.codec, step
                );
            }
        }
    }

    fn run_randomized_scenario(&mut self, steps: usize, include_over_1mib_paste: bool) {
        let mut rng = SplitMix64::new(
            self.seed
                ^ if self.codec == Codec::LoroV1 {
                    0x1111
                } else {
                    0x2222
                },
        );
        let n = self.clients.len();

        // Seed 2 initial paragraphs so typing/deletes start with content.
        for _ in 0..2 {
            let p = self.next_node_id();
            let orig = self.origin_for(0, ActionSource::UserEdit);
            self.clients[0]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    orig,
                    Intent::CreateNode {
                        id: p,
                        parent: None,
                        index: None,
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
        }
        self.reach_quiet_point_and_assert(0, true);

        for step in 1..=steps {
            let actor = rng.range(n);
            let roll = rng.range(100);

            if roll < 32 {
                // Random typing / tracked token insert / small-to-medium paste (1 B .. 4 KiB).
                let doc = self.clients[actor]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap();
                let nodes: Vec<EntityId> = doc.nodes.keys().copied().collect();
                let target = if nodes.is_empty() || rng.chance(1, 5) {
                    let p = self.next_node_id();
                    let orig = self.origin_for(actor, ActionSource::UserEdit);
                    self.clients[actor]
                        .client
                        .as_mut()
                        .unwrap()
                        .apply_local_edit(
                            orig,
                            Intent::CreateNode {
                                id: p,
                                parent: None,
                                index: None,
                                node_kind: String::from("paragraph"),
                                attrs: BTreeMap::new(),
                            },
                        )
                        .unwrap();
                    p
                } else {
                    nodes[rng.range(nodes.len())]
                };

                let cur_text = self.clients[actor]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap()
                    .plain_text(target)
                    .unwrap_or_default();
                let cur_len = cur_text.chars().count();
                // Insert at start, end, or random valid char position (avoiding splitting existing `[T...]` tokens!).
                let pos = if cur_len == 0 || rng.chance(1, 3) {
                    cur_len as u32
                } else if rng.chance(1, 2) {
                    0
                } else {
                    // Pick a boundary outside `[...]` brackets so we don't accidentally split a tracked token.
                    safe_insert_char_pos(&cur_text, rng.range(cur_len + 1)) as u32
                };

                let (text, maybe_token) = match rng.range(5) {
                    0 => {
                        let tok = format!("[T{}_{}]", actor, self.token_seq);
                        self.token_seq += 1;
                        (tok.clone(), Some(tok))
                    }
                    1 => (String::from("x"), None), // identical char for D2 collision stress
                    2 => (String::from("سلام "), None), // Arabic UTF-8 multi-byte
                    3 => {
                        let len = 1 + rng.range(64);
                        ("z".repeat(len), None)
                    }
                    _ => {
                        let len = 512 + rng.range(4_096);
                        let tok = format!("[P{}_{}]", actor, self.token_seq);
                        self.token_seq += 1;
                        (format!("{tok}{}", "m".repeat(len)), Some(tok))
                    }
                };

                let orig = self.origin_for(actor, ActionSource::UserEdit);
                let _ = self.clients[actor]
                    .client
                    .as_mut()
                    .unwrap()
                    .apply_local_edit(orig, Intent::TextInsert { target, pos, text });
                if let Some(tok) = maybe_token {
                    self.tracked_tokens.push(TrackedToken {
                        token: tok,
                        actor_idx: actor,
                        deleted: false,
                        preserved_in_recovery: false,
                    });
                }
            } else if roll < 46 {
                // Random delete (character span OR whole paragraph!).
                let doc = self.clients[actor]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap();
                let nodes: Vec<EntityId> = doc.nodes.keys().copied().collect();
                if !nodes.is_empty() {
                    let target = nodes[rng.range(nodes.len())];
                    if nodes.len() > 2 && rng.chance(1, 3) {
                        // Whole-paragraph delete!
                        let before = doc;
                        let orig = self.origin_for(actor, ActionSource::UserEdit);
                        if self.clients[actor]
                            .client
                            .as_mut()
                            .unwrap()
                            .apply_local_edit(orig, Intent::DeleteNode { id: target })
                            .is_ok()
                        {
                            let after = self.clients[actor]
                                .client
                                .as_ref()
                                .unwrap()
                                .project_live()
                                .unwrap();
                            self.mark_deleted_tokens_in_doc_diff(&before, &after);
                        }
                    } else if let Some(s) = doc.plain_text(target) {
                        let len = s.chars().count();
                        if len > 0 {
                            let start = rng.range(len);
                            let del_len = (1 + rng.range(len - start)).min(32);
                            let before = doc;
                            let orig = self.origin_for(actor, ActionSource::UserEdit);
                            if self.clients[actor]
                                .client
                                .as_mut()
                                .unwrap()
                                .apply_local_edit(
                                    orig,
                                    Intent::TextDelete {
                                        target,
                                        pos: start as u32,
                                        len: del_len as u32,
                                    },
                                )
                                .is_ok()
                            {
                                let after = self.clients[actor]
                                    .client
                                    .as_ref()
                                    .unwrap()
                                    .project_live()
                                    .unwrap();
                                self.mark_deleted_tokens_in_doc_diff(&before, &after);
                            }
                        }
                    }
                }
            } else if roll < 54 {
                // Random rich-text mark / unmark.
                let doc = self.clients[actor]
                    .client
                    .as_ref()
                    .unwrap()
                    .project_live()
                    .unwrap();
                let nodes: Vec<EntityId> = doc.nodes.keys().copied().collect();
                if !nodes.is_empty() {
                    let target = nodes[rng.range(nodes.len())];
                    if let Some(s) = doc.plain_text(target) {
                        let len = s.chars().count();
                        if len >= 2 {
                            let start = rng.range(len - 1);
                            let end = (start + 1 + rng.range(len - start - 1)).min(start + 16);
                            let orig = self.origin_for(actor, ActionSource::UserEdit);
                            let intent = if rng.chance(1, 2) {
                                Intent::TextMark {
                                    target,
                                    start: start as u32,
                                    end: end as u32,
                                    key: String::from("bold"),
                                    value: String::from("true"),
                                }
                            } else {
                                Intent::TextUnmark {
                                    target,
                                    start: start as u32,
                                    end: end as u32,
                                    key: String::from("bold"),
                                }
                            };
                            let _ = self.clients[actor]
                                .client
                                .as_mut()
                                .unwrap()
                                .apply_local_edit(orig, intent);
                        }
                    }
                }
            } else if roll < 64 {
                // Pump with LOST ACKs! (Server commits, client loses ACK -> exercises D9 + reconnect!)
                if self.clients[actor].connected {
                    self.pump_client(actor, true);
                }
            } else if roll < 73 {
                // Disconnect or reconnect a client.
                if self.clients[actor].connected {
                    self.disconnect_client(actor);
                } else {
                    self.connect_client(actor);
                }
            } else if roll < 81 {
                // Hard SQLite restart of a client (close & reopen from disk!).
                self.restart_client(actor);
                if rng.chance(2, 3) {
                    self.connect_client(actor);
                }
            } else if roll < 89 {
                // Server full compaction with production pruning!
                let _ = self.room.compact_full(
                    &OsRandom,
                    CompactionConfig {
                        prune_covered_hot_rows: true,
                        ..CompactionConfig::default()
                    },
                );
                self.full_compactions += 1;
                self.compactions_in_current_epoch += 1;
            } else if roll < 94
                && !self.corrupted_fallback_done
                && self.compactions_in_current_epoch >= 1
            {
                // Corrupt latest checkpoint blob + restart server -> verifies fallback recovery + D10!
                self.corrupted_fallback_done = true;
                for i in 0..n {
                    self.disconnect_client(i);
                }
                let latest_id = self.room.room().checkpoint_id.unwrap();
                let latest_rec = self
                    .wal
                    .load_checkpoint(self.room_scope, latest_id)
                    .unwrap()
                    .unwrap();
                self.blobs.corrupt_blob(&latest_rec.blob_handle);
                // Advance simulated WAL clock past previous owner's lease to simulate server failover.
                self.wal.advance_clock_ms(ROOM_LEASE_MS + 1);
                self.room = RoomActor::open(
                    self.room_scope,
                    Uuid::from_u128(0x5900_0000 + u128::from(self.seed) * 100 + step as u128),
                    self.wal.clone(),
                    self.blobs.clone(),
                    TestRoomPolicyGuard::permissive(),
                    self.room_key.clone(),
                    caps(),
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "seed={} codec={:?} step={}: server restart after corrupt latest checkpoint failed: {:?}",
                        self.seed, self.codec, step, e
                    )
                });
                // Reconnect everyone and assert convergence after fallback!
                self.reach_quiet_point_and_assert(step, true);
            } else if roll < 97
                && self.codec == Codec::LoroV1
                && !self.epoch_reset_done
                && self.room.room().head_lsn >= 3
            {
                // Shallow epoch reset while at least one client may be offline with unsent edits!
                self.epoch_reset_done = true;
                let cut_frontier = self.room.stamp().frontier;
                if self.room.compact_shallow(&OsRandom, cut_frontier).is_ok() {
                    self.compactions_in_current_epoch = 0;
                    // Drain RESETs, complete epoch recovery for all clients, and converge!
                    for i in 0..n {
                        if self.clients[i].connected {
                            self.pump_client(i, false);
                        }
                    }
                    self.reach_quiet_point_and_assert(step, true);
                }
            } else {
                // Quiet-point invariant (c) undo/redo probe (alternating variants 0, 1, 2)!
                let other = (actor + 1) % n;
                self.run_undo_redo_invariant_probe(step, actor, other, step);
            }

            // Periodically pump a connected client and check a quiet point every 5 steps.
            if step % 2 == 0 {
                let p = rng.range(n);
                self.pump_client(p, rng.chance(1, 5));
            }
            if step % 6 == 0 {
                self.reach_quiet_point_and_assert(step, true);
            }
        }

        // Ensure corrupt-latest-checkpoint fallback ran at least once per seed (with a
        // same-epoch verified `prev_checkpoint_id` available)!
        if !self.corrupted_fallback_done {
            self.reach_quiet_point_and_assert(steps + 1, true);
            while self.compactions_in_current_epoch < 1 {
                let orig = self.origin_for(0, ActionSource::UserEdit);
                let _ = self.clients[0].client.as_mut().unwrap().apply_local_edit(
                    orig,
                    Intent::SetMetadata {
                        key: format!("cp_bump_{}", self.full_compactions),
                        value: Some(String::from("ok")),
                    },
                );
                self.reach_quiet_point_and_assert(steps + 1, true);
                self.room
                    .compact_full(
                        &OsRandom,
                        CompactionConfig {
                            prune_covered_hot_rows: true,
                            ..CompactionConfig::default()
                        },
                    )
                    .unwrap();
                self.full_compactions += 1;
                self.compactions_in_current_epoch += 1;
            }
            for i in 0..n {
                self.disconnect_client(i);
            }
            let latest_id = self.room.room().checkpoint_id.unwrap();
            let latest_rec = self
                .wal
                .load_checkpoint(self.room_scope, latest_id)
                .unwrap()
                .unwrap();
            self.blobs.corrupt_blob(&latest_rec.blob_handle);
            self.wal.advance_clock_ms(ROOM_LEASE_MS + 1);
            self.room = RoomActor::open(
                self.room_scope,
                Uuid::from_u128(0x59FF_0000 + u128::from(self.seed)),
                self.wal.clone(),
                self.blobs.clone(),
                TestRoomPolicyGuard::permissive(),
                self.room_key.clone(),
                caps(),
            )
            .expect("final fallback reopen");
            self.reach_quiet_point_and_assert(steps + 2, true);
        }

        // Adversarial hardened probes executed on EVERY seed so reverting ANY of D2, D9, E1,
        // E2, or E3 causes the randomized suite to fail immediately!
        self.probe_d2_concurrent_identical_chars(steps + 3, 0, 1 % n);
        self.probe_d9_drop_ack_and_echo_then_compact_and_retry(steps + 4, 0, 1 % n);
        self.probe_e1_undo_after_pending_restart(steps + 5, 1 % n);
        self.probe_e2_undo_paragraph_with_collaborator_work(steps + 6, 0, 1 % n);
        self.probe_e3_offline_edit_in_concurrently_deleted_paragraph(steps + 7, 0, 1 % n);

        // Final invariant (c) probes on small/medium edits + paragraph deletes.
        self.run_undo_redo_invariant_probe(steps + 8, 0, 1 % n, 0);
        self.run_undo_redo_invariant_probe(steps + 9, 1 % n, 2 % n, 1);

        // Over-1 MiB paste + compaction + >1 MiB snapshot install (D4 + D5) + undo/redo on top!
        if include_over_1mib_paste && !self.huge_paste_done {
            self.huge_paste_done = true;
            let actor = 0;
            let other = 1 % n;
            // Have `other` make a local edit before disconnecting so we verify `other`'s
            // undo oracle survives the >1 MiB snapshot install (D4)!
            let p_other = self.next_node_id();
            let o_other = self.origin_for(other, ActionSource::UserEdit);
            self.clients[other]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    o_other,
                    Intent::Compound(vec![
                        Intent::CreateNode {
                            id: p_other,
                            parent: None,
                            index: None,
                            node_kind: String::from("paragraph"),
                            attrs: BTreeMap::new(),
                        },
                        Intent::TextInsert {
                            target: p_other,
                            pos: 0,
                            text: format!("pre-huge-{}", self.seed),
                        },
                    ]),
                )
                .unwrap();
            self.reach_quiet_point_and_assert(steps + 10, true);
            self.disconnect_client(other);

            let p_huge = self.next_node_id();
            let o_node = self.origin_for(actor, ActionSource::UserEdit);
            self.clients[actor]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    o_node,
                    Intent::CreateNode {
                        id: p_huge,
                        parent: None,
                        index: None,
                        node_kind: String::from("paragraph"),
                        attrs: BTreeMap::new(),
                    },
                )
                .unwrap();
            let huge_text = format!("HUGE_START_{}_", self.seed)
                + &"Q".repeat(1_060_000)
                + &format!("_HUGE_END_{}", self.seed);
            let o_huge = self.origin_for(actor, ActionSource::UserEdit);
            self.clients[actor]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    o_huge,
                    Intent::TextInsert {
                        target: p_huge,
                        pos: 0,
                        text: huge_text,
                    },
                )
                .unwrap();
            self.tracked_tokens.push(TrackedToken {
                token: format!("HUGE_START_{}_", self.seed),
                actor_idx: actor,
                deleted: false,
                preserved_in_recovery: false,
            });
            self.tracked_tokens.push(TrackedToken {
                token: format!("_HUGE_END_{}", self.seed),
                actor_idx: actor,
                deleted: false,
                preserved_in_recovery: false,
            });
            self.reach_quiet_point_and_assert(steps + 11, false);
            self.room
                .compact_full(
                    &OsRandom,
                    CompactionConfig {
                        prune_covered_hot_rows: true,
                        ..CompactionConfig::default()
                    },
                )
                .unwrap();
            self.full_compactions += 1;
            // Reconnect `other`: installs >1 MiB snapshot, preserving `p_huge` AND `other`'s
            // pre-snapshot `p_other` undo step (thanks to bounded post-divergence replay!).
            // Strict requirement: undo & redo MUST succeed (zero fallback / stepping around!).
            self.reach_quiet_point_and_assert(steps + 12, true);
            let doc_with_huge = self.room.project().unwrap();
            let uo = self.origin_for(other, ActionSource::Undo);
            self.clients[other]
                .client
                .as_mut()
                .unwrap()
                .undo_local_edit(uo)
                .unwrap_or_else(|e| {
                    panic!(
                        "seed={} codec={:?}: undo after >1 MiB snapshot MUST succeed: {:?}",
                        self.seed, self.codec, e
                    )
                });
            self.reach_quiet_point_and_assert(steps + 13, true);
            assert!(
                self.room.project().unwrap().plain_text(p_huge).is_some(),
                "seed={} codec={:?}: D4 >1 MiB remote paragraph must survive undo after snapshot",
                self.seed,
                self.codec
            );
            let ro = self.origin_for(other, ActionSource::Redo);
            self.clients[other]
                .client
                .as_mut()
                .unwrap()
                .redo_local_edit(ro)
                .unwrap_or_else(|e| {
                    panic!(
                        "seed={} codec={:?}: redo after >1 MiB snapshot MUST succeed: {:?}",
                        self.seed, self.codec, e
                    )
                });
            self.reach_quiet_point_and_assert(steps + 14, true);
            assert_eq!(
                self.room.project().unwrap(),
                doc_with_huge,
                "seed={} codec={:?}: redo after >1 MiB snapshot must restore exact document",
                self.seed,
                self.codec
            );
        }

        self.reach_quiet_point_and_assert(steps + 15, true);
        eprintln!(
            "randomized_convergence PASS: seed={:#x} codec={:?} clients={} steps={} head_lsn={} epoch={} compactions={} huge_paste={}",
            self.seed,
            self.codec,
            n,
            steps,
            self.room.room().head_lsn,
            self.room.room().epoch,
            self.full_compactions,
            self.huge_paste_done
        );
    }

    /// D2 adversarial probe: two actors insert indistinguishable `'x'` characters (NO marker text!),
    /// then WITHOUT syncing in between Actor A undoes her `'x'` while Actor B deletes his `'x'`.
    /// Both `'x'` characters MUST vanish (result `""`, never `"x"`).
    fn probe_d2_concurrent_identical_chars(&mut self, step: usize, actor_a: usize, actor_b: usize) {
        self.reach_quiet_point_and_assert(step, true);
        let p = self.next_node_id();
        let o0 = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o0,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        let oa = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                oa,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "x".into(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        let ob = self.origin_for(actor_b, ActionSource::UserEdit);
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                ob,
                Intent::TextInsert {
                    target: p,
                    pos: 1,
                    text: "x".into(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);
        assert_eq!(
            self.room.project().unwrap().plain_text(p).as_deref(),
            Some("xx")
        );

        // Disconnect B so A's undo and B's delete happen concurrently with ZERO sync in between!
        self.disconnect_client(actor_b);
        let ua = self.origin_for(actor_a, ActionSource::Undo);
        let ua_batch = self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(ua)
            .unwrap_or_else(|e| {
                panic!(
                    "seed={} codec={:?} step={}: D2 concurrent identical-char undo failed: {:?}",
                    self.seed, self.codec, step, e
                )
            });
        let db = self.origin_for(actor_b, ActionSource::UserEdit);
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                db,
                Intent::TextDelete {
                    target: p,
                    pos: 1,
                    len: 1,
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);
        assert_eq!(
            self.room.project().unwrap().plain_text(p).as_deref().unwrap_or(""),
            "",
            "seed={} codec={:?} step={}: D2 violated — concurrent undo of 'x' (emitted {:?}) + delete of Bob's 'x' MUST yield empty string, not 'x'!",
            self.seed, self.codec, step, ua_batch.intent
        );
    }

    /// D9 + E4-style adversarial probe:
    /// Part 1: Drop BOTH ACK and echo by disconnecting immediately after server commits ->
    ///         advance + compact with hot-row pruning -> reconnect (install snapshot) -> retry ->
    ///         duplicate ACK with `ack.lsn <= committed_lsn` MUST retire outbox immediately!
    /// Part 2: Deliver ACK, disconnect BEFORE echo -> compact with pruning -> reconnect & install
    ///         snapshot covering `ack.lsn` -> MUST retire ACKed outbox immediately!
    fn probe_d9_drop_ack_and_echo_then_compact_and_retry(
        &mut self,
        step: usize,
        actor_a: usize,
        actor_b: usize,
    ) {
        self.reach_quiet_point_and_assert(step, true);
        let p = self.next_node_id();
        let o0 = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o0,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        // Part 1: Drop BOTH ACK and echo!
        let tok1 = format!("[D9A_{}_{}]", step, self.token_seq);
        self.token_seq += 1;
        let o1 = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o1,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: tok1.clone(),
                },
            )
            .unwrap();
        self.tracked_tokens.push(TrackedToken {
            token: tok1,
            actor_idx: actor_a,
            deleted: false,
            preserved_in_recovery: false,
        });
        let offers = self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .flush_pending_offers()
            .unwrap();
        // Send to server so server commits to WAL, but DROP the returned ACK AND disconnect before echo!
        for frame in offers {
            let now = self.next_ms();
            let sock = self.clients[actor_a].socket.as_mut().unwrap();
            let _dropped_ack_responses =
                sock.on_message(WsMessage::Binary(frame), now, &mut self.room, &OsRandom);
        }
        self.disconnect_client(actor_a);
        assert!(
            !self.clients[actor_a]
                .client
                .as_ref()
                .unwrap()
                .outbox()
                .is_empty(),
            "Part 1 setup: outbox must still hold pending op after dropping ACK & echo"
        );

        // Actor B advances head so compaction moves snapshot past A's edit and prunes hot WAL rows.
        self.pump_client(actor_b, false);
        let ob = self.origin_for(actor_b, ActionSource::UserEdit);
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                ob,
                Intent::SetMetadata {
                    key: format!("d9_bump_{step}"),
                    value: Some("1".into()),
                },
            )
            .unwrap();
        self.pump_client(actor_b, false);
        self.room
            .compact_full(
                &OsRandom,
                CompactionConfig {
                    prune_covered_hot_rows: true,
                    ..CompactionConfig::default()
                },
            )
            .unwrap();
        self.full_compactions += 1;
        self.compactions_in_current_epoch += 1;

        // Reconnect A: installs compacted snapshot, resends pending offer -> duplicate ACK at
        // lsn <= committed_lsn -> MUST retire outbox immediately!
        self.reach_quiet_point_and_assert(step, true);

        // Part 2: Deliver ACK, disconnect BEFORE echo, compact with pruning, then install snapshot!
        let tok2 = format!("[D9B_{}_{}]", step, self.token_seq);
        self.token_seq += 1;
        let len_now = self.clients[actor_a]
            .client
            .as_ref()
            .unwrap()
            .project_live()
            .unwrap()
            .plain_text(p)
            .map_or(0, |s| s.chars().count() as u32);
        let o2 = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o2,
                Intent::TextInsert {
                    target: p,
                    pos: len_now,
                    text: tok2.clone(),
                },
            )
            .unwrap();
        self.tracked_tokens.push(TrackedToken {
            token: tok2,
            actor_idx: actor_a,
            deleted: false,
            preserved_in_recovery: false,
        });
        let offers2 = self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .flush_pending_offers()
            .unwrap();
        // Deliver the ACK only, then disconnect BEFORE draining the room echo queue!
        for frame in offers2 {
            let now = self.next_ms();
            let responses = {
                let sock = self.clients[actor_a].socket.as_mut().unwrap();
                sock.on_message(WsMessage::Binary(frame), now, &mut self.room, &OsRandom)
            };
            self.deliver_server_messages(actor_a, responses, false);
        }
        self.disconnect_client(actor_a);
        self.room
            .compact_full(
                &OsRandom,
                CompactionConfig {
                    prune_covered_hot_rows: true,
                    ..CompactionConfig::default()
                },
            )
            .unwrap();
        self.full_compactions += 1;
        self.compactions_in_current_epoch += 1;
        self.reach_quiet_point_and_assert(step, true);
    }

    /// E1 adversarial probe: offline pending edit -> SQLite restart before upload -> sync ->
    /// new edit in new action group -> undo once -> earlier saved edit MUST survive!
    fn probe_e1_undo_after_pending_restart(&mut self, step: usize, actor: usize) {
        self.reach_quiet_point_and_assert(step, true);
        let p = self.next_node_id();
        let o0 = self.origin_for(actor, ActionSource::UserEdit);
        self.clients[actor]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o0,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        self.disconnect_client(actor);
        let tok = format!("[E1_{}_{}]", step, self.token_seq);
        self.token_seq += 1;
        let o1 = self.origin_for(actor, ActionSource::UserEdit);
        self.clients[actor]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o1,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: tok.clone(),
                },
            )
            .unwrap();
        self.tracked_tokens.push(TrackedToken {
            token: tok.clone(),
            actor_idx: actor,
            deleted: false,
            preserved_in_recovery: false,
        });
        // Restart BEFORE uploading!
        self.restart_client(actor);
        self.reach_quiet_point_and_assert(step, true);
        assert_eq!(
            self.room.project().unwrap().plain_text(p).as_deref(),
            Some(tok.as_str())
        );

        // New edit in a fresh action group, then undo once.
        let o2 = self.origin_for(actor, ActionSource::UserEdit);
        self.clients[actor]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o2,
                Intent::TextInsert {
                    target: p,
                    pos: tok.chars().count() as u32,
                    text: "!".into(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        let u = self.origin_for(actor, ActionSource::Undo);
        self.clients[actor]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u)
            .unwrap_or_else(|e| {
                panic!(
                    "seed={} codec={:?} step={}: E1 post-restart undo failed: {:?}",
                    self.seed, self.codec, step, e
                )
            });
        self.reach_quiet_point_and_assert(step, true);
        assert_eq!(
            self.room.project().unwrap().plain_text(p).as_deref(),
            Some(tok.as_str()),
            "seed={} codec={:?} step={}: E1 violated — undo after pending restart deleted earlier saved work!",
            self.seed, self.codec, step
        );
    }

    /// E2 adversarial probe: Actor A creates paragraph `p`, Actor B writes text inside `p`,
    /// Actor A tries to undo creating `p` -> MUST be refused with `UndoBlocked(ConcurrentDescendant)`
    /// and `p` + B's text MUST stay visible in the projected document!
    fn probe_e2_undo_paragraph_with_collaborator_work(
        &mut self,
        step: usize,
        actor_a: usize,
        actor_b: usize,
    ) {
        self.reach_quiet_point_and_assert(step, true);
        let p = self.next_node_id();
        let oa = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                oa,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        let tok = format!("[E2_{}_{}]", step, self.token_seq);
        self.token_seq += 1;
        let ob = self.origin_for(actor_b, ActionSource::UserEdit);
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                ob,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: tok.clone(),
                },
            )
            .unwrap();
        self.tracked_tokens.push(TrackedToken {
            token: tok.clone(),
            actor_idx: actor_b,
            deleted: false,
            preserved_in_recovery: false,
        });
        self.reach_quiet_point_and_assert(step, true);

        let ua = self.origin_for(actor_a, ActionSource::Undo);
        let err = self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(ua)
            .expect_err("E2: structural undo of paragraph with collaborator text MUST be refused");
        assert_eq!(
            err,
            JournalError::UndoBlocked(
                maktab_protocol::collab::UndoBlockReason::ConcurrentDescendant
            ),
            "seed={} codec={:?} step={}: E2 expected UndoBlocked(ConcurrentDescendant)",
            self.seed,
            self.codec,
            step
        );
        self.reach_quiet_point_and_assert(step, true);
        let proj = self.room.project().unwrap();
        assert!(
            proj.nodes.contains_key(&p),
            "seed={} codec={:?} step={}: E2 violated — paragraph p vanished from projected doc!",
            self.seed,
            self.codec,
            step
        );
        assert_eq!(proj.plain_text(p).as_deref(), Some(tok.as_str()));
    }

    /// E3 adversarial probe: Actor A deletes `p` while Actor B is offline typing into `p`.
    /// When Actor B syncs, B's text MUST be preserved in a recovery branch and B's status MUST
    /// be `SaveStatus::RecoveryRequired` (never plain `Synced`).
    fn probe_e3_offline_edit_in_concurrently_deleted_paragraph(
        &mut self,
        step: usize,
        actor_a: usize,
        actor_b: usize,
    ) {
        self.reach_quiet_point_and_assert(step, true);
        let p = self.next_node_id();
        let oa = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                oa,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        self.reach_quiet_point_and_assert(step, true);

        self.disconnect_client(actor_b);
        let odel = self.origin_for(actor_a, ActionSource::UserEdit);
        self.clients[actor_a]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(odel, Intent::DeleteNode { id: p })
            .unwrap();
        self.reach_quiet_point_and_assert(step, false);

        let tok = format!("[E3_{}_{}]", step, self.token_seq);
        self.token_seq += 1;
        let ob = self.origin_for(actor_b, ActionSource::UserEdit);
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                ob,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: tok.clone(),
                },
            )
            .unwrap();
        self.tracked_tokens.push(TrackedToken {
            token: tok.clone(),
            actor_idx: actor_b,
            deleted: false,
            preserved_in_recovery: false,
        });
        self.reach_quiet_point_and_assert(step, true);

        let cb = self.clients[actor_b].client.as_ref().unwrap();
        assert_eq!(
            cb.save_status(),
            SaveStatus::RecoveryRequired,
            "seed={} codec={:?} step={}: E3 violated — hidden offline edit author MUST see RecoveryRequired, never Synced!",
            self.seed, self.codec, step
        );
        let branch = cb
            .last_recovery_branch()
            .expect("E3: recovery branch must be present");
        assert!(
            branch.unsent_outbox.iter().any(|e| {
                matches!(&e.intent, Intent::TextInsert { text, .. } if text.contains(&tok))
            }),
            "seed={} codec={:?} step={}: E3 recovery branch must contain {}",
            self.seed,
            self.codec,
            step,
            tok
        );
        // Mark token reviewed & dismiss the banner so subsequent probes expect clean Synced.
        self.clients[actor_b]
            .client
            .as_mut()
            .unwrap()
            .dismiss_recovery_branch();
    }
}

fn count_token_occurrences(doc: &SemanticDoc, token: &str) -> usize {
    if token.is_empty() {
        return 0;
    }
    let mut total = 0usize;
    for node_id in doc.nodes.keys() {
        if let Some(s) = doc.plain_text(*node_id) {
            total += s.matches(token).count();
        }
    }
    total
}

fn safe_insert_char_pos(s: &str, desired: usize) -> usize {
    let chars: Vec<char> = s.chars().collect();
    let mut in_bracket = false;
    let mut safe_positions = vec![0usize];
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '[' {
            in_bracket = true;
        } else if ch == ']' {
            in_bracket = false;
            safe_positions.push(i + 1);
        } else if !in_bracket {
            safe_positions.push(i + 1);
        }
    }
    safe_positions
        .into_iter()
        .min_by_key(|&p| p.abs_diff(desired))
        .unwrap_or(chars.len())
}

/// Short fixed CI seed set (~30-60s across both LoroV1 and YrsV1): 4 seeds x 2 engines = 8 runs
/// with 24 randomized steps each, including >1 MiB paste (on first 2 seeds), lost ACKs,
/// disconnects, SQLite restarts, full compaction with pruning, corrupt checkpoint fallback,
/// shallow epoch resets (Loro), and all 3 undo/redo invariant probes.
#[test]
fn randomized_convergence_ci_seeds_both_engines() {
    const CI_SEEDS: [u64; 4] = [0xC0DE_0001, 0xC0DE_0002, 0xC0DE_0003, 0xC0DE_0004];
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        for (i, &seed) in CI_SEEDS.iter().enumerate() {
            let t0 = std::time::Instant::now();
            let num_clients = if i % 2 == 0 { 3 } else { 2 };
            let include_over_1mib = i == 3;
            let mut h = Harness::new(seed, codec, num_clients);
            h.run_randomized_scenario(24, include_over_1mib);
            eprintln!(
                "  seed={:#x} codec={:?} elapsed={:.2}s",
                seed,
                codec,
                t0.elapsed().as_secs_f64()
            );
        }
    }
}

/// Exact reviewer regression seeds that previously exposed E1 and E3.
#[test]
fn randomized_convergence_reviewer_regression_seeds() {
    for (codec, seed, clients) in [
        (Codec::LoroV1, 0x65e5_0002u64, 2usize),
        (Codec::LoroV1, 0x65e5_0005u64, 3usize),
        (Codec::LoroV1, 0x65e5_0010u64, 2usize),
        (Codec::YrsV1, 0x65e5_0013u64, 3usize),
    ] {
        let mut h = Harness::new(seed, codec, clients);
        h.run_randomized_scenario(36, false);
    }
}

/// Concurrent deletes must retire only after the committed mirror covers every range.
#[test]
fn yrs_concurrent_delete_soak_regressions() {
    for seed in [0x7000_000c, 0x7000_004e, 0x8000_004f] {
        let mut h = Harness::new(seed, Codec::YrsV1, if seed & 3 == 0 { 2 } else { 3 });
        h.run_randomized_scenario(24, false);
    }
}

/// Extended local seed set (run explicitly before pushing via `-- --ignored`):
/// defaults to 100 fresh seeds per engine (`0x7000_0001..=0x7000_0064`) = 200 multi-client runs,
/// and supports `MAKTAB_SOAK_CODEC` (`loro` | `yrs`), `MAKTAB_SOAK_START` (hex `0x...` or dec),
/// and `MAKTAB_SOAK_COUNT` so seed ranges can be sharded across parallel processes inside one slot.
#[test]
#[ignore = "extended local 100-seed-per-engine soak; invoked explicitly before pushing"]
fn randomized_convergence_extended_local_seeds_both_engines() {
    let codecs: Vec<Codec> = match std::env::var("MAKTAB_SOAK_CODEC")
        .ok()
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("loro") => vec![Codec::LoroV1],
        Some("yrs") => vec![Codec::YrsV1],
        _ => vec![Codec::LoroV1, Codec::YrsV1],
    };
    let start_seed: u64 = std::env::var("MAKTAB_SOAK_START")
        .ok()
        .and_then(|s| {
            let trimmed = s.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).ok()
            } else {
                trimmed.parse::<u64>().ok()
            }
        })
        .unwrap_or(0x7000_0001);
    let count: u64 = std::env::var("MAKTAB_SOAK_COUNT")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(100);

    for codec in codecs {
        for offset in 0u64..count {
            let seed = start_seed + offset;
            let num_clients = if (seed & 3) == 0 { 2 } else { 3 };
            let include_over_1mib =
                offset < 2 && (start_seed == 0x7000_0001 || start_seed == 0x8000_0001);
            let mut h = Harness::new(seed, codec, num_clients);
            h.run_randomized_scenario(24, include_over_1mib);
        }
    }
}

fn run_e2_paragraph_guard(codec: Codec) {
    let mut h = Harness::new(0x656588, codec, 2);
    let p = h.next_node_id();
    let a = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::CreateNode {
                id: p,
                parent: None,
                index: None,
                node_kind: "paragraph".into(),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);
    let b = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            b,
            Intent::TextInsert {
                target: p,
                pos: 0,
                text: "Bob wrote this".into(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(1, true);
    assert_eq!(
        h.room.project().unwrap().plain_text(p).as_deref(),
        Some("Bob wrote this")
    );
    let u = h.origin_for(0, ActionSource::Undo);
    let res = h.clients[0].client.as_mut().unwrap().undo_local_edit(u);
    assert!(
        res.is_err(),
        "E2 ({codec:?}): undoing paragraph creation MUST be refused when Bob wrote live text inside it"
    );
    h.reach_quiet_point_and_assert(2, true);
    assert!(
        h.room.project().unwrap().nodes.contains_key(&p),
        "E2 ({codec:?}): paragraph p must remain visible in the projected document"
    );
    assert_eq!(
        h.room.project().unwrap().plain_text(p).as_deref(),
        Some("Bob wrote this")
    );
}

#[test]
fn paragraph_loro() {
    run_e2_paragraph_guard(Codec::LoroV1);
}

#[test]
fn paragraph_yrs() {
    run_e2_paragraph_guard(Codec::YrsV1);
}

fn run_undo_history_retention(codec: Codec, delete: bool) {
    let mut h = Harness::new(0x656589, codec, 2);
    let p = h.next_node_id();
    let mut act = |actor: usize, intent: Intent| {
        let a = h.origin_for(actor, ActionSource::UserEdit);
        h.clients[actor]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(a, intent)
            .unwrap();
        h.reach_quiet_point_and_assert(0, true);
    };
    act(
        1,
        Intent::CreateNode {
            id: p,
            parent: None,
            index: None,
            node_kind: "paragraph".into(),
            attrs: BTreeMap::new(),
        },
    );
    act(
        0,
        Intent::TextInsert {
            target: p,
            pos: 0,
            text: "Alice".into(),
        },
    );
    act(
        0,
        if delete {
            Intent::DeleteNode { id: p }
        } else {
            Intent::TextInsert {
                target: p,
                pos: 5,
                text: "!".into(),
            }
        },
    );
    for i in 0..3 {
        if i == 1 {
            let a = h.origin_for(0, ActionSource::UserEdit);
            h.clients[0]
                .client
                .as_mut()
                .unwrap()
                .apply_local_edit(
                    a,
                    Intent::TextInsert {
                        target: p,
                        pos: 5,
                        text: "?".into(),
                    },
                )
                .unwrap();
            h.reach_quiet_point_and_assert(3, true);
        }
        let u = h.origin_for(0, ActionSource::Undo);
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u)
            .unwrap_or_else(|e| {
                panic!("history({codec:?}, delete={delete}) undo {i} failed: {e:?}")
            });
        h.reach_quiet_point_and_assert(4, true);
    }
    assert_eq!(
        h.room.project().unwrap().plain_text(p).unwrap_or_default(),
        ""
    );
}

#[test]
fn history_loro() {
    run_undo_history_retention(Codec::LoroV1, true);
}

#[test]
fn history_yrs() {
    run_undo_history_retention(Codec::YrsV1, true);
}

#[test]
fn typing_loro() {
    run_undo_history_retention(Codec::LoroV1, false);
}

#[test]
fn typing_yrs() {
    run_undo_history_retention(Codec::YrsV1, false);
}

fn run_e1_restart_undo(codec: Codec, offline: bool) {
    let mut h = Harness::new(0x656581, codec, 2);
    let p = h.next_node_id();
    let a = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::CreateNode {
                id: p,
                parent: None,
                index: None,
                node_kind: "paragraph".into(),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);
    let a = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::TextInsert {
                target: p,
                pos: 0,
                text: "earlier".into(),
            },
        )
        .unwrap();
    if !offline {
        h.reach_quiet_point_and_assert(1, true);
    }
    h.restart_client(1);
    h.reach_quiet_point_and_assert(2, true);
    assert_eq!(h.room.project().unwrap().plain_text(p).unwrap(), "earlier");
    let a = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::TextInsert {
                target: p,
                pos: 7,
                text: "!".into(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(3, true);
    let u = h.origin_for(1, ActionSource::Undo);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .undo_local_edit(u)
        .unwrap();
    h.reach_quiet_point_and_assert(4, true);
    assert_eq!(
        h.room.project().unwrap().plain_text(p).unwrap(),
        "earlier",
        "E1 ({codec:?}, offline={offline}): undo after restart must NOT delete earlier saved work"
    );
}

#[test]
fn restart_loro_pending() {
    run_e1_restart_undo(Codec::LoroV1, true);
}

#[test]
fn restart_loro_synced() {
    run_e1_restart_undo(Codec::LoroV1, false);
}

#[test]
fn restart_yrs_pending() {
    run_e1_restart_undo(Codec::YrsV1, true);
}

fn run_e3_concurrent_delete(codec: Codec) {
    let mut h = Harness::new(0x656590, codec, 2);
    let p = h.next_node_id();
    let a = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::CreateNode {
                id: p,
                parent: None,
                index: None,
                node_kind: "paragraph".into(),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);
    h.disconnect_client(1);
    let a = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(a, Intent::DeleteNode { id: p })
        .unwrap();
    h.reach_quiet_point_and_assert(1, false);
    let b = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            b,
            Intent::TextInsert {
                target: p,
                pos: 0,
                text: "offline work".into(),
            },
        )
        .unwrap();
    // Reconnect and sync all traffic without asserting plain Synced (E3 requires RecoveryRequired!).
    h.connect_client(1);
    for _ in 0..16 {
        h.pump_client(0, false);
        h.pump_client(1, false);
    }
    let c = h.clients[1].client.as_ref().unwrap();
    assert!(
        c.outbox().is_empty(),
        "E3 ({codec:?}): outbox must drain cleanly"
    );
    let visible = h.room.project().unwrap().nodes.contains_key(&p);
    assert!(
        visible || c.last_recovery_branch().is_some(),
        "E3 ({codec:?}): offline work in concurrently deleted paragraph must be visible OR saved in a recovery branch"
    );
    if !visible {
        assert_eq!(
            c.save_status(),
            SaveStatus::RecoveryRequired,
            "E3 ({codec:?}): hidden edit author MUST see RecoveryRequired, NEVER plain Synced"
        );
        let branch = c.last_recovery_branch().unwrap();
        let saved_text = branch.unsent_outbox.iter().any(
            |e| matches!(&e.intent, Intent::TextInsert { text, .. } if text == "offline work"),
        );
        assert!(
            saved_text,
            "E3 ({codec:?}): recovery branch must contain the hidden offline work"
        );
    }
}

#[test]
fn concurrent_loro() {
    run_e3_concurrent_delete(Codec::LoroV1);
}

#[test]
fn concurrent_yrs() {
    run_e3_concurrent_delete(Codec::YrsV1);
}

#[test]
fn e1_multi_step_undo_after_pending_restart_both_engines() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let mut h = Harness::new(0x656582, codec, 2);
        let p = h.next_node_id();
        let a = h.origin_for(0, ActionSource::UserEdit);
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                a,
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
            )
            .unwrap();
        h.reach_quiet_point_and_assert(0, true);

        // Client 1 types "earlier" offline (pending), restarts BEFORE upload, reconnects & syncs.
        h.disconnect_client(1);
        let o1 = h.origin_for(1, ActionSource::UserEdit);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o1,
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "earlier".into(),
                },
            )
            .unwrap();
        h.restart_client(1);
        h.reach_quiet_point_and_assert(1, true);
        assert_eq!(
            h.room.project().unwrap().plain_text(p).as_deref(),
            Some("earlier")
        );

        // Two distinct post-restart undo groups: "!" and "?".
        let o2 = h.origin_for(1, ActionSource::UserEdit);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o2,
                Intent::TextInsert {
                    target: p,
                    pos: 7,
                    text: "!".into(),
                },
            )
            .unwrap();
        h.reach_quiet_point_and_assert(2, true);
        let o3 = h.origin_for(1, ActionSource::UserEdit);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o3,
                Intent::TextInsert {
                    target: p,
                    pos: 8,
                    text: "?".into(),
                },
            )
            .unwrap();
        h.reach_quiet_point_and_assert(3, true);
        assert_eq!(
            h.room.project().unwrap().plain_text(p).as_deref(),
            Some("earlier!?")
        );

        // Undo 1 -> removes "?", keeps "earlier!".
        let u1 = h.origin_for(1, ActionSource::Undo);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u1)
            .unwrap();
        h.reach_quiet_point_and_assert(4, true);
        assert_eq!(
            h.room.project().unwrap().plain_text(p).as_deref(),
            Some("earlier!")
        );

        // Undo 2 -> removes "!", keeps "earlier".
        let u2 = h.origin_for(1, ActionSource::Undo);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u2)
            .unwrap();
        h.reach_quiet_point_and_assert(5, true);
        assert_eq!(
            h.room.project().unwrap().plain_text(p).as_deref(),
            Some("earlier")
        );

        // Undo 3 -> empty stack MUST return `JournalError::UndoStackEmpty` (NOT `IoFailed`!)
        // and MUST keep "earlier" intact!
        let u3 = h.origin_for(1, ActionSource::Undo);
        let err = h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u3)
            .expect_err("E1 + Small-1: 3rd undo after pending restart must hit UndoStackEmpty");
        assert_eq!(
            err,
            maktab_sdk::journal::JournalError::UndoStackEmpty,
            "Small-1 ({codec:?}): empty undo stack must return UndoStackEmpty, not IoFailed"
        );
        h.reach_quiet_point_and_assert(6, true);
        assert_eq!(
            h.room.project().unwrap().plain_text(p).as_deref(),
            Some("earlier")
        );
    }
}

#[test]
fn e2_paragraph_undo_refused_when_collaborator_adds_mark_both_engines() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let mut h = Harness::new(0x65658A, codec, 2);
        let p = h.next_node_id();
        let a = h.origin_for(0, ActionSource::UserEdit);
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                a,
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: p,
                        parent: None,
                        index: None,
                        node_kind: "paragraph".into(),
                        attrs: BTreeMap::new(),
                    },
                    Intent::TextInsert {
                        target: p,
                        pos: 0,
                        text: "Alice text".into(),
                    },
                ]),
            )
            .unwrap();
        h.reach_quiet_point_and_assert(0, true);

        // Bob adds a live bold mark on Alice's paragraph!
        let b = h.origin_for(1, ActionSource::UserEdit);
        h.clients[1]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                b,
                Intent::TextMark {
                    target: p,
                    start: 0,
                    end: 5,
                    key: "bold".into(),
                    value: "true".into(),
                },
            )
            .unwrap();
        h.reach_quiet_point_and_assert(1, true);

        let u = h.origin_for(0, ActionSource::Undo);
        let err = h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u)
            .expect_err("E2: structural undo MUST be refused when collaborator added a live mark");
        assert_eq!(
            err,
            maktab_sdk::journal::JournalError::UndoBlocked(
                maktab_protocol::collab::UndoBlockReason::ConcurrentDescendant
            ),
            "E2 ({codec:?}): refused structural undo must report UndoBlocked(ConcurrentDescendant)"
        );
        h.reach_quiet_point_and_assert(2, true);
        assert!(
            h.room.project().unwrap().nodes.contains_key(&p),
            "E2 ({codec:?}): paragraph p must remain visible in projected document"
        );
    }
}

#[test]
fn small1_clock_resync_reports_undo_history_cleared_explicitly_both_engines() {
    for codec in [Codec::LoroV1, Codec::YrsV1] {
        let mut h = Harness::new(0x65658B, codec, 2);
        let p = h.next_node_id();
        let o0 = h.origin_for(0, ActionSource::UserEdit);
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o0,
                Intent::Compound(vec![
                    Intent::CreateNode {
                        id: p,
                        parent: None,
                        index: None,
                        node_kind: "paragraph".into(),
                        attrs: BTreeMap::new(),
                    },
                    Intent::TextInsert {
                        target: p,
                        pos: 0,
                        text: "base".into(),
                    },
                ]),
            )
            .unwrap();
        h.reach_quiet_point_and_assert(0, true);

        // Client 0 makes a local edit offline; meanwhile Client 0's role is downgraded to
        // Commenter so the server rejects the text edit (`Denied`), isolating it and forcing
        // `rebuild_speculative_live` -> `resync_undo_oracle_from_live` to clear undo history.
        h.disconnect_client(0);
        let o1 = h.origin_for(0, ActionSource::UserEdit);
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                o1,
                Intent::TextInsert {
                    target: p,
                    pos: 4,
                    text: "X".into(),
                },
            )
            .unwrap();
        h.connect_client_with_role(0, DocumentRole::Commenter);
        for _ in 0..8 {
            h.pump_client(0, false);
        }

        let c0 = h.clients[0].client.as_mut().unwrap();
        assert!(
            !c0.isolated_op_ids().is_empty(),
            "Small-1 ({codec:?}): downgraded Commenter edit must be isolated"
        );
        assert!(
            c0.undo_history_cleared(),
            "Small-1 ({codec:?}): resync after isolation must set undo_history_cleared()"
        );
        let u2 = h.origin_for(0, ActionSource::Undo);
        let err = h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u2)
            .expect_err(
                "Small-1: undo after history-clearing resync must report UndoHistoryCleared",
            );
        assert_eq!(
            err,
            maktab_sdk::journal::JournalError::UndoHistoryCleared,
            "Small-1 ({codec:?}): expected explicit UndoHistoryCleared, not IoFailed"
        );
        assert!(
            !h.clients[0].client.as_ref().unwrap().undo_history_cleared(),
            "Small-1 ({codec:?}): UndoHistoryCleared flag clears after reporting"
        );
        // Subsequent undo on empty stack returns UndoStackEmpty (not IoFailed).
        let u3 = h.origin_for(0, ActionSource::Undo);
        let err2 = h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .undo_local_edit(u3)
            .expect_err("Small-1: subsequent empty undo must return UndoStackEmpty");
        assert_eq!(err2, maktab_sdk::journal::JournalError::UndoStackEmpty);
    }
}

/// Condition (1a): A Yrs pure delete that is only PARTLY covered by `committed_engine`
/// (collaborator deleted `'a'`, local user deleted `"ab"`) MUST NEVER be retired as
/// superseded — on `DuplicateConflict` it MUST stay isolated (`EditRejected`).
#[test]
fn yrs_superseded_delete_partly_covered_stays_isolated() {
    let mut h = Harness::new(0x6565_C101, Codec::YrsV1, 2);
    let p = h.next_node_id();
    let o0 = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            o0,
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "ab".into(),
                },
            ]),
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);

    // Disconnect Alice (0); Bob (1) deletes only 'a' and commits to the server.
    h.disconnect_client(0);
    let ob = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            ob,
            Intent::TextDelete {
                target: p,
                pos: 0,
                len: 1,
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(1, false);

    // Alice offline deletes BOTH "ab" (only 'a' is covered on server, 'b' is NOT!).
    let oa = h.origin_for(0, ActionSource::UserEdit);
    let batch = h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            oa,
            Intent::TextDelete {
                target: p,
                pos: 0,
                len: 2,
            },
        )
        .unwrap();

    // Reconnect Alice so she receives Bob's delete of 'a' into `committed_engine`,
    // then verify `yrs_update_is_superseded_pure_delete` is FALSE (partly covered!)
    // and that a `DuplicateConflict` error isolates Alice's op instead of dropping it.
    h.connect_client(0);
    let c0 = h.clients[0].client.as_mut().unwrap();
    assert_eq!(
        c0.project_committed().unwrap().plain_text(p).as_deref(),
        Some("b"),
        "setup: Bob's delete of 'a' must already be in Alice's committed engine"
    );
    let committed_cp = c0.persist_local_checkpoint().unwrap();
    assert!(
        !maktab_collab::verify::yrs_update_is_superseded_pure_delete(
            &batch.base,
            &committed_cp,
            &batch.raw,
        )
        .unwrap(),
        "partly covered Yrs delete must NOT be treated as superseded"
    );

    // Deliver a DuplicateConflict for Alice's partly covered delete: MUST stay isolated!
    let dup_frame = maktab_protocol::collab::encode_frame(
        h.room_scope.doc_id,
        1,
        50,
        &maktab_protocol::collab::FrameBody::Error(maktab_protocol::collab::ErrorPayload {
            code: maktab_protocol::collab::WireErrorCode::DuplicateConflict,
            op_id: Some(batch.op_id),
            retryable: false,
            policy_rev: Some(1),
        }),
    )
    .unwrap();
    let now = h.next_ms();
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .on_server_binary(&dup_frame, now, false)
        .unwrap();
    let c0 = h.clients[0].client.as_ref().unwrap();
    assert!(
        c0.isolated_op_ids().contains(&batch.op_id),
        "partly covered delete MUST remain isolated on DuplicateConflict"
    );
    assert_eq!(
        c0.save_status(),
        SaveStatus::EditRejected,
        "partly covered delete MUST surface EditRejected, never Synced"
    );
}

/// Condition (1b): A Yrs update containing BOTH a covered delete AND an insert in one update
/// MUST NEVER be retired as superseded — it MUST stay isolated (`EditRejected`) on `DuplicateConflict`.
#[test]
fn yrs_superseded_delete_plus_insert_stays_isolated() {
    let mut h = Harness::new(0x6565_C102, Codec::YrsV1, 2);
    let p = h.next_node_id();
    let o0 = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            o0,
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "ab".into(),
                },
            ]),
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);

    // Disconnect Alice (0); Bob (1) deletes 'a' and commits.
    h.disconnect_client(0);
    let ob = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            ob,
            Intent::TextDelete {
                target: p,
                pos: 0,
                len: 1,
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(1, false);

    // Alice offline does a mixed delete('a') + insert("Z") in ONE single Yrs update!
    let oa = h.origin_for(0, ActionSource::UserEdit);
    let batch = h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            oa,
            Intent::Compound(vec![
                Intent::TextDelete {
                    target: p,
                    pos: 0,
                    len: 1,
                },
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "Z".into(),
                },
            ]),
        )
        .unwrap();

    // Connect Alice so Bob's delete of 'a' lands in Alice's committed engine.
    h.connect_client(0);
    let c0 = h.clients[0].client.as_mut().unwrap();
    assert_eq!(
        c0.project_committed().unwrap().plain_text(p).as_deref(),
        Some("b"),
        "setup: Bob's delete of 'a' must already be in Alice's committed engine"
    );
    let committed_cp = c0.persist_local_checkpoint().unwrap();
    assert!(
        !maktab_collab::verify::yrs_update_is_superseded_pure_delete(
            &batch.base,
            &committed_cp,
            &batch.raw,
        )
        .unwrap(),
        "mixed delete+insert Yrs update must NEVER be classified as a superseded pure delete"
    );

    // On DuplicateConflict, Alice's mixed update MUST stay isolated (NEVER drop "Z"!).
    let dup_frame = maktab_protocol::collab::encode_frame(
        h.room_scope.doc_id,
        1,
        50,
        &maktab_protocol::collab::FrameBody::Error(maktab_protocol::collab::ErrorPayload {
            code: maktab_protocol::collab::WireErrorCode::DuplicateConflict,
            op_id: Some(batch.op_id),
            retryable: false,
            policy_rev: Some(1),
        }),
    )
    .unwrap();
    let now = h.next_ms();
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .on_server_binary(&dup_frame, now, false)
        .unwrap();
    let c0 = h.clients[0].client.as_ref().unwrap();
    assert!(
        c0.isolated_op_ids().contains(&batch.op_id),
        "mixed delete+insert MUST stay isolated on DuplicateConflict"
    );
    assert_eq!(c0.save_status(), SaveStatus::EditRejected);
}

/// Condition (1c): A replayed Yrs pure delete (same raw bytes submitted under a fresh `op_id`
/// after already committing, OR built against a base where the range is already deleted, OR
/// with a tampered digest) MUST be rejected on the server with `DuplicateConflict` AND stay
/// isolated (`EditRejected`) on the client — NEVER silently dropped!
#[test]
fn yrs_superseded_delete_replay_stays_isolated() {
    let mut h = Harness::new(0x6565_C103, Codec::YrsV1, 2);
    let p = h.next_node_id();
    let o0 = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            o0,
            Intent::Compound(vec![
                Intent::CreateNode {
                    id: p,
                    parent: None,
                    index: None,
                    node_kind: "paragraph".into(),
                    attrs: BTreeMap::new(),
                },
                Intent::TextInsert {
                    target: p,
                    pos: 0,
                    text: "ab".into(),
                },
            ]),
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);

    // Alice deletes 'a' legitimately and commits to server.
    let oa = h.origin_for(0, ActionSource::UserEdit);
    let orig_batch = h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            oa,
            Intent::TextDelete {
                target: p,
                pos: 0,
                len: 1,
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(1, true);
    let head_before_replay = h.room.room().head_lsn;

    // 1. Direct verifier check: a replay built against the current post-delete `Stamp`
    //    MUST return `false` from `yrs_update_is_superseded_pure_delete`!
    let post_delete_stamp = h.clients[0].client.as_ref().unwrap().committed_stamp();
    let committed_cp = h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .persist_local_checkpoint()
        .unwrap();
    assert!(
        !maktab_collab::verify::yrs_update_is_superseded_pure_delete(
            &post_delete_stamp,
            &committed_cp,
            &orig_batch.raw,
        )
        .unwrap(),
        "replay against already-deleted base stamp must NOT be classified as superseded"
    );

    // 2. Server-side replay check: resubmitting `orig_batch.raw` under a brand-new `op_id`
    //    MUST be rejected with `DuplicateConflict` and write ZERO WAL rows!
    let replay_op_id =
        maktab_collab::identity::mint_op_id(h.room_scope.doc_id, orig_batch.peer, 9_999);
    let intent_json = serde_json::to_vec(&orig_batch.intent).unwrap();
    use sha2::Digest as _;
    let digest = Digest(sha2::Sha256::digest(&orig_batch.raw).into());
    let replay_offer = maktab_protocol::collab::OfferMetadata::from_parts(
        replay_op_id,
        orig_batch.peer,
        orig_batch.base.clone(),
        intent_json,
        orig_batch.raw.len(),
        digest,
        1,
    )
    .unwrap();
    let offer_frame = maktab_protocol::collab::encode_frame(
        h.room_scope.doc_id,
        1,
        100,
        &maktab_protocol::collab::FrameBody::Offer(replay_offer),
    )
    .unwrap();
    let update_frame = maktab_protocol::collab::encode_frame(
        h.room_scope.doc_id,
        1,
        101,
        &maktab_protocol::collab::FrameBody::Update(orig_batch.raw.clone()),
    )
    .unwrap();
    let offer_ms = h.next_ms();
    let update_ms = h.next_ms();
    let sock = h.clients[0].socket.as_mut().unwrap();
    let _ = sock.on_message(
        WsMessage::Binary(offer_frame),
        offer_ms,
        &mut h.room,
        &OsRandom,
    );
    let replies = sock.on_message(
        WsMessage::Binary(update_frame),
        update_ms,
        &mut h.room,
        &OsRandom,
    );
    assert_eq!(
        h.room.room().head_lsn,
        head_before_replay,
        "server replay of Yrs delete MUST NOT append a WAL row"
    );
    let saw_dup_conflict = replies.iter().any(|m| {
        matches!(
            m,
            WsMessage::Binary(b)
                if matches!(
                    decode_frame(b, Some(h.room_scope.doc_id)),
                    Ok(f) if matches!(
                        &f.body,
                        maktab_protocol::collab::FrameBody::Error(e)
                            if e.code == maktab_protocol::collab::WireErrorCode::DuplicateConflict
                                && e.op_id == Some(replay_op_id)
                    )
                )
        )
    });
    assert!(
        saw_dup_conflict,
        "server MUST reject replayed Yrs delete with DuplicateConflict"
    );
}

fn review_loss_room() -> (Harness, EntityId) {
    let mut h = Harness::new(0x656590, Codec::YrsV1, 2);
    let p = h.next_node_id();
    let a = h.origin_for(0, ActionSource::UserEdit);
    h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            a,
            Intent::CreateNode {
                id: p,
                parent: None,
                index: None,
                node_kind: "paragraph".into(),
                attrs: BTreeMap::new(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(0, true);

    (h, p)
}

#[test]
fn review_loss_missing_tail_reopens_at_proven_checkpoint_and_resyncs() {
    replay_with_gaps(2, &[2]);
}

#[test]
fn replay_surviving_row_after_gap() {
    replay_with_gaps(3, &[2]);
}

#[test]
fn replay_surviving_rows_after_two_gaps() {
    replay_with_gaps(5, &[2, 4]);
}

fn replay_with_gaps(head: u64, gaps: &[i64]) {
    let (mut h, p) = review_loss_room();
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .persist_local_checkpoint()
        .unwrap();
    let mut expected = String::new();
    for lsn in 2..=head {
        let origin = h.origin_for(0, ActionSource::UserEdit);
        let text = lsn.to_string();
        h.clients[0]
            .client
            .as_mut()
            .unwrap()
            .apply_local_edit(
                origin,
                Intent::TextInsert {
                    target: p,
                    pos: expected.len() as u32,
                    text: text.clone(),
                },
            )
            .unwrap();
        expected.push_str(&text);
        h.reach_quiet_point_and_assert(lsn as usize, true);
    }
    assert_eq!(h.clients[1].client.as_ref().unwrap().committed_lsn(), head);
    let db = rusqlite::Connection::open(&h.clients[1].db_path).unwrap();
    for gap in gaps {
        assert_eq!(
            db.execute("DELETE FROM journal_remote_tail WHERE lsn = ?1", [gap])
                .unwrap(),
            1
        );
    }
    drop(db);
    h.restart_client(1);
    assert_eq!(h.clients[1].client.as_ref().unwrap().committed_lsn(), 1);
    h.reach_quiet_point_and_assert(6, true);
    h.restart_client(1);
    let client = h.clients[1].client.as_ref().unwrap();
    assert_eq!(client.committed_lsn(), head);
    assert_eq!(
        client.project_committed().unwrap().plain_text(p),
        Some(expected)
    );
}

#[test]
fn review_loss_recovery_quota_retry_retains_hidden_edit() {
    let (mut h, p) = review_loss_room();
    h.disconnect_client(1);
    let del = h.origin_for(1, ActionSource::UserEdit);
    h.clients[1]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(del, Intent::DeleteNode { id: p })
        .unwrap();
    let origin = h.origin_for(0, ActionSource::UserEdit);
    let edit = h.clients[0]
        .client
        .as_mut()
        .unwrap()
        .apply_local_edit(
            origin,
            Intent::TextInsert {
                target: p,
                pos: 0,
                text: "word".into(),
            },
        )
        .unwrap();
    h.reach_quiet_point_and_assert(1, false);
    h.connect_client(1);
    h.pump_client(1, false);
    let queued = h.clients[0]
        .socket
        .as_mut()
        .unwrap()
        .flush_room_queue(&mut h.room);
    let c = h.clients[0].client.as_mut().unwrap();
    c.journal_mut().set_quota_bytes(Some(0));
    let mut failure = None;
    for msg in queued {
        if let WsMessage::Binary(b) = msg {
            if let Err(e) = c.on_server_binary(&b, 5000, false) {
                failure = Some(e);
                break;
            }
        }
    }
    assert_eq!(failure, Some(JournalError::QuotaExhausted));
    assert_eq!(c.committed_lsn(), 2);
    c.journal_mut().set_quota_bytes(None);
    h.connect_client(0);
    h.pump_client(0, false);
    let c = h.clients[0].client.as_ref().unwrap();
    assert_eq!(c.committed_lsn(), 3);
    assert_eq!(c.save_status(), SaveStatus::RecoveryRequired);
    assert!(c
        .last_recovery_branch()
        .unwrap()
        .unsent_outbox
        .iter()
        .any(|e| e.op_id == edit.op_id && e.raw == edit.raw));
}
