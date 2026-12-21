//! Authoritative single-writer collaboration room actor (`S05-02`).
//!
//! - Loads on demand from the last verified checkpoint (falling back to the previous
//!   verified checkpoint on corruption; never opening an empty room) plus committed WAL tail.
//! - Holds a 15-second database-clock lease renewed every 5 seconds with a monotonic
//!   `writer_fence`; stale writers can never advance head.
//! - Freezes a catch-up boundary on `HELLO`, replays missing committed pairs in LSN order,
//!   and drains buffered events without gaps or duplicates.
//! - Sheds `PRESENCE` before pausing durable writes, and disconnects lagging consumers with
//!   a resumable cursor.
//! - Immediately cuts off open connections when permissions, ACL generation, or restore
//!   generation change, or when a restore fence activates.

use crate::collab::admission::{
    admit_offer_pair, authorize_session_for_room, validate_uploaded_checkpoint, AdmissionOutcome,
    AuthenticatedSession, RoomPolicyGuard,
};
use crate::collab::checkpoint::{
    load_verified_with_fallback, CheckpointBlobStore, CheckpointRecord, RoomScope,
};
use crate::collab::compactor::{
    run_full_compaction, run_shallow_epoch_transition, CompactionConfig, FullCompactionResult,
    ShallowTransitionResult,
};
use crate::collab::crypto::RoomCipherKey;
use crate::collab::wal::{AcquiredLease, OutboxRow, RoomRow, RoomWalStore, WalChangeRow};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    Admission, Checkpoint, Codec, Cut, ErrorPayload, FrameBody, HelloPayload, NeedPayload,
    NeedReason, OfferMetadata, PeerId, PresencePayload, ResetPayload, SnapshotPayload, Stamp,
    WelcomePayload, WireErrorCode, WireLimits, HEARTBEAT_INTERVAL_MS, ROOM_LEASE_MS,
};
use maktab_protocol::ActorId;
use std::collections::{BTreeMap, VecDeque};
use uuid::Uuid;

/// Default maximum durable outbound events queued per subscriber before disconnecting the
/// lagging consumer with a resumable cursor.
pub const DEFAULT_SUBSCRIBER_QUEUE_CAP: usize = 256;

/// One outbound message enqueued for a connected subscriber session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoomOutbound {
    Control(FrameBody),
    CommittedPair {
        offer: OfferMetadata,
        raw: Vec<u8>,
    },
    /// Server-initiated close after revocation, restore fence, shallow reset, or lag eviction.
    Close {
        code: WireErrorCode,
        resumable_lsn: u64,
    },
}

/// Active subscriber state inside a live [`RoomActor`].
#[derive(Clone, Debug)]
pub struct SubscriberState {
    pub session: AuthenticatedSession,
    pub epoch: u32,
    pub last_delivered_lsn: u64,
    pub closed: bool,
    pub close_reason: Option<WireErrorCode>,
    pub queue: VecDeque<RoomOutbound>,
    pub dropped_presence: u64,
}

impl SubscriberState {
    fn new(session: AuthenticatedSession, epoch: u32, last_delivered_lsn: u64) -> Self {
        Self {
            session,
            epoch,
            last_delivered_lsn,
            closed: false,
            close_reason: None,
            queue: VecDeque::new(),
            dropped_presence: 0,
        }
    }

    fn push_presence(&mut self, presence: PresencePayload, max_queue: usize) {
        if self.closed {
            return;
        }
        // Shed presence first whenever the subscriber queue is at or above half capacity.
        if self.queue.len() >= (max_queue / 2).max(1) {
            self.dropped_presence = self.dropped_presence.saturating_add(1);
            return;
        }
        self.queue
            .push_back(RoomOutbound::Control(FrameBody::Presence(presence)));
    }

    fn push_durable(&mut self, item: RoomOutbound, max_queue: usize) {
        if self.closed {
            return;
        }
        // Shed any queued presence frames first before considering lag eviction.
        if self.queue.len() >= max_queue {
            let before = self.queue.len();
            self.queue
                .retain(|msg| !matches!(msg, RoomOutbound::Control(FrameBody::Presence(_))));
            self.dropped_presence = self
                .dropped_presence
                .saturating_add((before - self.queue.len()) as u64);
        }
        if self.queue.len() >= max_queue {
            // Disconnect lagging consumer cleanly with a resumable cursor.
            self.queue.clear();
            self.closed = true;
            self.close_reason = Some(WireErrorCode::RateLimited);
            self.queue.push_back(RoomOutbound::Close {
                code: WireErrorCode::RateLimited,
                resumable_lsn: self.last_delivered_lsn,
            });
            return;
        }
        if let RoomOutbound::CommittedPair { ref offer, .. } = item {
            if let Some(lsn) = offer.lsn {
                self.last_delivered_lsn = self.last_delivered_lsn.max(lsn);
            }
        }
        self.queue.push_back(item);
    }

    fn force_close(&mut self, code: WireErrorCode, error_frame: Option<FrameBody>) {
        if self.closed {
            return;
        }
        if let Some(frame) = error_frame {
            self.queue.push_back(RoomOutbound::Control(frame));
        }
        self.closed = true;
        self.close_reason = Some(code);
        self.queue.push_back(RoomOutbound::Close {
            code,
            resumable_lsn: self.last_delivered_lsn,
        });
    }
}

/// Authoritative single-writer room actor for one document `D = (tenant, workspace, doc)`.
pub struct RoomActor<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard> {
    scope: RoomScope,
    wal: W,
    blobs: B,
    policy: P,
    cipher_key: RoomCipherKey,
    caps: EngineCapabilities,
    lease: AcquiredLease,
    room: RoomRow,
    active_checkpoint_record: CheckpointRecord,
    floor_checkpoint: Checkpoint,
    engine: Box<dyn CollabEngine>,
    cached_tail: Vec<WalChangeRow>,
    peer_hwm: BTreeMap<u64, u64>,
    subscribers: BTreeMap<Uuid, SubscriberState>,
    subscriber_queue_cap: usize,
    recovered_from_fallback: bool,
    replayed_outbox_events: Vec<Uuid>,
}

impl<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard> RoomActor<W, B, P> {
    /// Load a room from durable storage:
    /// 1. Acquire the database-clock writer lease (`ROOM_LEASE_MS`).
    /// 2. Load the latest verified checkpoint (falling back to the previous verified
    ///    checkpoint if the latest blob is corrupt; failing closed if both fail — NEVER
    ///    opening an empty room).
    /// 3. Replay committed WAL rows above the loaded checkpoint in ascending LSN order.
    /// 4. Replay undispatched outbox rows from any prior crash between commit and publish.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        scope: RoomScope,
        owner: Uuid,
        wal: W,
        blobs: B,
        policy: P,
        cipher_key: RoomCipherKey,
        caps: EngineCapabilities,
    ) -> Result<Self, WireErrorCode> {
        let lease = wal.acquire_lease(scope, owner, ROOM_LEASE_MS)?;
        let room = wal.load_room(scope)?.ok_or(WireErrorCode::Denied)?;
        if room.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if room.is_vault {
            return Err(WireErrorCode::Denied);
        }

        let latest_id = room.checkpoint_id.ok_or(WireErrorCode::CorruptCheckpoint)?;
        let latest_rec = wal
            .load_checkpoint(scope, latest_id)?
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        let prev_rec = match room.prev_checkpoint_id {
            Some(pid) => wal.load_checkpoint(scope, pid)?,
            None => None,
        };

        let (loaded_rec, floor_cp, used_fallback) = load_verified_with_fallback(
            &blobs,
            &cipher_key,
            scope,
            &latest_rec,
            prev_rec.as_ref(),
            room.codec,
            room.manifest_digest,
            caps,
        )
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

        let mut engine = open_engine(
            EngineConfig {
                doc_id: scope.doc_id,
                codec: room.codec,
                schema: room.schema,
                epoch: room.epoch,
                peer: PeerId(2),
                manifest: room.manifest_digest,
            },
            caps,
        )
        .map_err(|_| WireErrorCode::CodecMismatch)?;
        if !floor_cp.snapshot.is_empty() {
            engine
                .restore(&floor_cp)
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        }

        let tail = wal.read_tail(scope, loaded_rec.at_lsn, Some(room.head_lsn), &cipher_key)?;
        let mut peer_hwm = loaded_rec.peer_hwm.clone();
        let mut expected_lsn = loaded_rec.at_lsn;
        for row in &tail {
            if row.lsn != expected_lsn + 1 {
                return Err(WireErrorCode::CorruptCheckpoint);
            }
            expected_lsn = row.lsn;
            if row.epoch == room.epoch {
                let applied = engine
                    .import(&row.raw)
                    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
                if applied.pending {
                    return Err(WireErrorCode::CorruptCheckpoint);
                }
            }
            let entry = peer_hwm.entry(row.peer.0).or_insert(0);
            *entry = (*entry).max(row.lsn);
        }
        if expected_lsn != room.head_lsn {
            return Err(WireErrorCode::CorruptCheckpoint);
        }

        // Recover any outbox events left undispatched by a crash between commit and broadcast.
        let undispatched: Vec<OutboxRow> = wal.read_undispatched_outbox(scope, &cipher_key)?;
        let mut replayed_outbox_events = Vec::with_capacity(undispatched.len());
        for ev in undispatched {
            wal.mark_outbox_dispatched(scope, ev.event_id)?;
            replayed_outbox_events.push(ev.event_id);
        }

        Ok(Self {
            scope,
            wal,
            blobs,
            policy,
            cipher_key,
            caps,
            lease,
            room,
            active_checkpoint_record: loaded_rec,
            floor_checkpoint: floor_cp,
            engine,
            cached_tail: tail,
            peer_hwm,
            subscribers: BTreeMap::new(),
            subscriber_queue_cap: DEFAULT_SUBSCRIBER_QUEUE_CAP,
            recovered_from_fallback: used_fallback,
            replayed_outbox_events,
        })
    }

    pub fn set_subscriber_queue_cap(&mut self, cap: usize) {
        self.subscriber_queue_cap = cap.max(1);
    }

    pub fn room(&self) -> &RoomRow {
        &self.room
    }

    pub fn lease(&self) -> AcquiredLease {
        self.lease
    }

    pub fn wal(&self) -> &W {
        &self.wal
    }

    pub fn blobs(&self) -> &B {
        &self.blobs
    }

    pub fn policy(&self) -> &P {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut P {
        &mut self.policy
    }

    pub fn recovered_from_fallback(&self) -> bool {
        self.recovered_from_fallback
    }

    pub fn replayed_outbox_events(&self) -> &[Uuid] {
        &self.replayed_outbox_events
    }

    pub fn active_checkpoint_record(&self) -> &CheckpointRecord {
        &self.active_checkpoint_record
    }

    pub fn stamp(&self) -> Stamp {
        self.engine.stamp()
    }

    pub fn project(&self) -> Result<SemanticDoc, WireErrorCode> {
        self.engine
            .project()
            .map_err(|_| WireErrorCode::CorruptCheckpoint)
    }

    /// Renew the room's database-clock writer lease (called every 5 seconds).
    pub fn renew_lease(&mut self) -> Result<u64, WireErrorCode> {
        let until = self.wal.renew_lease(
            self.scope,
            self.lease.owner,
            self.lease.writer_fence,
            ROOM_LEASE_MS,
        )?;
        self.lease.lease_until_ms = until;
        Ok(until)
    }

    /// Refresh live room ACL/restore-fence state from the WAL store and immediately cut off
    /// any open subscriber whose authorization or restore generation is no longer valid.
    pub fn sync_access_from_store(&mut self) -> Result<usize, WireErrorCode> {
        let fresh = self
            .wal
            .load_room(self.scope)?
            .ok_or(WireErrorCode::Denied)?;
        let acl_changed = fresh.acl_generation != self.room.acl_generation;
        let restore_changed = fresh.restore_generation != self.room.restore_generation;
        let fenced = fresh.restore_fenced;
        self.room.acl_generation = fresh.acl_generation;
        self.room.restore_generation = fresh.restore_generation;
        self.room.restore_fenced = fresh.restore_fenced;
        self.room.policy_rev = fresh.policy_rev;

        if fenced {
            return Ok(self.cut_off_all(WireErrorCode::Unavailable));
        }
        if acl_changed || restore_changed {
            return Ok(self.cut_off_stale_sessions());
        }
        Ok(0)
    }

    /// Immediately cut off open sessions affected by an ACL or permission revocation.
    /// If `target_actor` is `None`, cuts off all sessions whose `acl_generation` or
    /// `restore_generation` no longer matches the room.
    pub fn on_access_change(
        &mut self,
        new_acl_generation: u64,
        new_restore_generation: Uuid,
        target_actor: Option<ActorId>,
    ) -> usize {
        self.room.acl_generation = new_acl_generation;
        self.room.restore_generation = new_restore_generation;
        let mut closed = 0usize;
        for sub in self.subscribers.values_mut() {
            if sub.closed {
                continue;
            }
            let targeted = target_actor.is_none_or(|a| sub.session.actor_id == a);
            let stale = sub.session.acl_generation != new_acl_generation
                || sub.session.restore_generation != new_restore_generation;
            if targeted && stale {
                sub.session.revoked = true;
                sub.force_close(
                    WireErrorCode::Revoked,
                    Some(FrameBody::Error(ErrorPayload {
                        op_id: None,
                        code: WireErrorCode::Revoked,
                        retryable: false,
                        policy_rev: Some(self.room.policy_rev),
                    })),
                );
                closed += 1;
            }
        }
        closed
    }

    /// Immediately cut off all open sessions (e.g., workspace or identity restore fence active).
    pub fn cut_off_all(&mut self, code: WireErrorCode) -> usize {
        let mut closed = 0usize;
        for sub in self.subscribers.values_mut() {
            if !sub.closed {
                sub.session.revoked = true;
                sub.force_close(
                    code,
                    Some(FrameBody::Error(ErrorPayload {
                        op_id: None,
                        code,
                        retryable: code == WireErrorCode::Unavailable,
                        policy_rev: Some(self.room.policy_rev),
                    })),
                );
                closed += 1;
            }
        }
        closed
    }

    fn cut_off_stale_sessions(&mut self) -> usize {
        let acl = self.room.acl_generation;
        let restore = self.room.restore_generation;
        self.on_access_change(acl, restore, None)
    }

    /// Negotiate a client `HELLO`, freeze a catch-up boundary, and enqueue `WELCOME`,
    /// `SNAPSHOT` (when behind `floor_lsn`), or ordered committed pairs through the frozen
    /// boundary. Sends `RESET` on stale epoch and `ERROR(UpgradeRequired/CodecMismatch)` on
    /// incompatible codec or schema.
    pub fn handle_hello(
        &mut self,
        session: AuthenticatedSession,
        client_epoch: u32,
        hello: &HelloPayload,
    ) -> Vec<RoomOutbound> {
        let _ = self.sync_access_from_store();
        if let Err(code) = authorize_session_for_room(&session, &self.room, false) {
            tracing::warn!(
                name: "ws.negotiate",
                codec = self.room.codec.as_str(),
                epoch = u64::from(self.room.epoch),
                outcome = "rejected",
                reason = code.as_str(),
            );
            return vec![
                RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code,
                    retryable: code == WireErrorCode::Unavailable,
                    policy_rev: Some(self.room.policy_rev),
                })),
                RoomOutbound::Close {
                    code,
                    resumable_lsn: hello.last_lsn,
                },
            ];
        }
        if hello.peer != session.bound_peer {
            return vec![
                RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code: WireErrorCode::ForeignClientId,
                    retryable: false,
                    policy_rev: Some(self.room.policy_rev),
                })),
                RoomOutbound::Close {
                    code: WireErrorCode::ForeignClientId,
                    resumable_lsn: hello.last_lsn,
                },
            ];
        }
        if hello.codec != self.room.codec {
            return vec![
                RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code: WireErrorCode::CodecMismatch,
                    retryable: false,
                    policy_rev: None,
                })),
                RoomOutbound::Close {
                    code: WireErrorCode::CodecMismatch,
                    resumable_lsn: hello.last_lsn,
                },
            ];
        }
        if hello.schema != self.room.schema {
            return vec![
                RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code: WireErrorCode::UpgradeRequired,
                    retryable: false,
                    policy_rev: None,
                })),
                RoomOutbound::Close {
                    code: WireErrorCode::UpgradeRequired,
                    resumable_lsn: hello.last_lsn,
                },
            ];
        }
        if hello.generation != self.room.acl_generation {
            return vec![
                RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code: WireErrorCode::Revoked,
                    retryable: false,
                    policy_rev: Some(self.room.policy_rev),
                })),
                RoomOutbound::Close {
                    code: WireErrorCode::Revoked,
                    resumable_lsn: hello.last_lsn,
                },
            ];
        }

        // Stale non-zero epoch triggers RESET immediately.
        if client_epoch != 0 && client_epoch != self.room.epoch {
            let cp_id = self
                .room
                .checkpoint_id
                .unwrap_or(self.active_checkpoint_record.checkpoint_id);
            tracing::info!(
                name: "epoch.reset",
                codec = self.room.codec.as_str(),
                epoch = u64::from(self.room.epoch),
                lsn = self.room.floor_lsn,
                outcome = "rejected",
                reason = "stale_epoch",
            );
            return vec![RoomOutbound::Control(FrameBody::Reset(ResetPayload {
                reason: ResetReason::StaleEpoch,
                current_epoch: self.room.epoch,
                checkpoint_id: cp_id,
                floor_lsn: self.room.floor_lsn,
            }))];
        }

        // Freeze catch-up boundary at current head_lsn.
        let boundary_lsn = self.room.head_lsn;
        let head_stamp = self.engine.stamp();
        let mut out = Vec::new();
        out.push(RoomOutbound::Control(FrameBody::Welcome(WelcomePayload {
            session: session.session_id,
            codec: self.room.codec,
            schema: self.room.schema,
            head_lsn: boundary_lsn,
            floor_lsn: self.room.floor_lsn,
            vector: head_stamp.vector.clone(),
            generation: self.room.acl_generation,
            limits: WireLimits::default(),
            heartbeat_ms: HEARTBEAT_INTERVAL_MS,
        })));

        let replay_from = if hello.last_lsn < self.room.floor_lsn
            || (hello.last_lsn == 0
                && self.active_checkpoint_record.at_lsn == 0
                && !self.floor_checkpoint.snapshot.is_empty())
        {
            // History before floor_lsn was compacted (or client needs initial genesis snapshot).
            out.push(RoomOutbound::Control(FrameBody::Snapshot(
                SnapshotPayload {
                    checkpoint_id: self.active_checkpoint_record.checkpoint_id,
                    at_lsn: self.active_checkpoint_record.at_lsn,
                    stamp: self.active_checkpoint_record.stamp.clone(),
                    digest: self.active_checkpoint_record.digest,
                    size: self.active_checkpoint_record.byte_len,
                    manifest: self.active_checkpoint_record.manifest_digest,
                    pending_digest: self.active_checkpoint_record.pending_digest,
                },
            )));
            self.active_checkpoint_record.at_lsn
        } else {
            hello.last_lsn
        };

        // Replay contiguous committed tail in LSN order up to the frozen boundary.
        let mut delivered = replay_from;
        for row in &self.cached_tail {
            if row.lsn > replay_from && row.lsn <= boundary_lsn {
                out.push(RoomOutbound::CommittedPair {
                    offer: wal_row_to_server_offer(row, self.room.codec, self.room.schema),
                    raw: row.raw.clone(),
                });
                delivered = row.lsn;
            }
        }

        // Register live subscriber starting at `delivered`.
        self.subscribers.insert(
            session.session_id,
            SubscriberState::new(session, self.room.epoch, delivered),
        );

        tracing::info!(
            name: "ws.negotiate",
            codec = self.room.codec.as_str(),
            epoch = u64::from(self.room.epoch),
            lsn = boundary_lsn,
            outcome = "imported",
            reason = "none",
        );
        out
    }

    /// Admit one client `OFFER + UPDATE` pair, committing atomically to WAL before
    /// promoting the live room engine, emitting `ACK`, and broadcasting to all active
    /// subscribers.
    ///
    /// If post-commit promotion of the in-memory engine ever fails, reloads from durable
    /// checkpoint + WAL state (never leaving in-memory state diverged from WAL).
    pub fn handle_client_offer(
        &mut self,
        session_id: Uuid,
        offer: &OfferMetadata,
        raw: &[u8],
        peer_counter: u64,
        rng: &dyn SecureRandom,
    ) -> Vec<RoomOutbound> {
        let _ = self.sync_access_from_store();
        let Some(sub) = self.subscribers.get(&session_id) else {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code: WireErrorCode::Revoked,
                retryable: false,
                policy_rev: Some(self.room.policy_rev),
            }))];
        };
        if sub.closed {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code: sub.close_reason.unwrap_or(WireErrorCode::Revoked),
                retryable: false,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
        let session = sub.session.clone();

        let head_cp = match self.engine.checkpoint(Cut::Full) {
            Ok(cp) => cp,
            Err(_) => {
                return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: Some(offer.op_id),
                    code: WireErrorCode::Unavailable,
                    retryable: true,
                    policy_rev: Some(self.room.policy_rev),
                }))];
            }
        };

        let outcome: AdmissionOutcome = admit_offer_pair(
            &self.wal,
            &self.policy,
            &self.cipher_key,
            rng,
            self.caps,
            &session,
            self.lease.owner,
            self.lease.writer_fence,
            &self.room,
            &self.floor_checkpoint,
            &head_cp,
            &self.cached_tail,
            offer,
            raw,
            peer_counter,
        );

        match outcome.admission {
            Admission::Commit { lsn } => {
                // Promote live engine from durable state; reload from WAL if promotion fails.
                if self.engine.import(raw).is_err() {
                    let _ = self.reload_engine_from_durable();
                } else {
                    self.room.head_lsn = lsn;
                    self.cached_tail.push(WalChangeRow {
                        lsn,
                        epoch: self.room.epoch,
                        op_id: offer.op_id,
                        peer: offer.peer,
                        actor_id: session.actor_id,
                        base_vector: offer.base.vector.clone(),
                        base_frontier: offer.base.frontier.clone(),
                        intent_json: offer.intent_json.clone(),
                        raw: raw.to_vec(),
                        raw_sha256: offer.sha256,
                        policy_rev: offer.policy_rev,
                        committed_at_ms: 0,
                    });
                    let hwm = self.peer_hwm.entry(offer.peer.0).or_insert(0);
                    *hwm = (*hwm).max(lsn);
                }

                // Broadcast committed pair to all open subscribers (including sender echo).
                if let (Some(b_offer), Some(b_raw)) =
                    (outcome.broadcast_offer, outcome.broadcast_raw)
                {
                    let cap = self.subscriber_queue_cap;
                    for s in self.subscribers.values_mut() {
                        if !s.closed {
                            s.push_durable(
                                RoomOutbound::CommittedPair {
                                    offer: b_offer.clone(),
                                    raw: b_raw.clone(),
                                },
                                cap,
                            );
                        }
                    }
                }
                if let Some(ev_id) = outcome.outbox_event_id {
                    let _ = self.wal.mark_outbox_dispatched(self.scope, ev_id);
                }

                let mut direct = Vec::new();
                if let Some(ack) = outcome.ack {
                    direct.push(RoomOutbound::Control(FrameBody::Ack(ack)));
                }
                direct
            }
            Admission::Duplicate { .. } => {
                // Reauthorized identical retry: return original ACK, zero extra broadcasts/WAL rows.
                let mut direct = Vec::new();
                if let Some(ack) = outcome.ack {
                    direct.push(RoomOutbound::Control(FrameBody::Ack(ack)));
                }
                direct
            }
            Admission::NeedBase => vec![RoomOutbound::Control(FrameBody::Need(NeedPayload {
                after_lsn: self.room.head_lsn,
                vector: self.engine.stamp().vector,
                reason: NeedReason::MissingBase,
            }))],
            Admission::Reject(code) => {
                vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                    op_id: Some(offer.op_id),
                    code,
                    retryable: matches!(
                        code,
                        WireErrorCode::Unavailable
                            | WireErrorCode::LeaseLost
                            | WireErrorCode::RateLimited
                    ),
                    policy_rev: Some(self.room.policy_rev),
                }))]
            }
        }
    }

    /// Validate an uploaded client checkpoint against foreign client IDs and unwritten clocks.
    pub fn validate_client_checkpoint_upload(
        &mut self,
        session_id: Uuid,
        uploaded_bytes: &[u8],
    ) -> Result<(), WireErrorCode> {
        let _ = self.sync_access_from_store();
        let sub = self
            .subscribers
            .get(&session_id)
            .ok_or(WireErrorCode::Revoked)?;
        if sub.closed {
            return Err(sub.close_reason.unwrap_or(WireErrorCode::Revoked));
        }
        let head_cp = self
            .engine
            .checkpoint(Cut::Full)
            .map_err(|_| WireErrorCode::Unavailable)?;
        validate_uploaded_checkpoint(&sub.session, &self.room, &head_cp, uploaded_bytes)
    }

    /// Respond to a client `NEED` frame with either `SNAPSHOT` (when behind `floor_lsn`) or
    /// missing committed pairs in LSN order.
    pub fn handle_need(&mut self, session_id: Uuid, need: &NeedPayload) -> Vec<RoomOutbound> {
        let _ = self.sync_access_from_store();
        let Some(sub) = self.subscribers.get(&session_id) else {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: None,
                code: WireErrorCode::Revoked,
                retryable: false,
                policy_rev: Some(self.room.policy_rev),
            }))];
        };
        if sub.closed {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: None,
                code: sub.close_reason.unwrap_or(WireErrorCode::Revoked),
                retryable: false,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
        if need.after_lsn < self.room.floor_lsn {
            return vec![RoomOutbound::Control(FrameBody::Snapshot(
                SnapshotPayload {
                    checkpoint_id: self.active_checkpoint_record.checkpoint_id,
                    at_lsn: self.active_checkpoint_record.at_lsn,
                    stamp: self.active_checkpoint_record.stamp.clone(),
                    digest: self.active_checkpoint_record.digest,
                    size: self.active_checkpoint_record.byte_len,
                    manifest: self.active_checkpoint_record.manifest_digest,
                    pending_digest: self.active_checkpoint_record.pending_digest,
                },
            ))];
        }
        let mut out = Vec::new();
        for row in &self.cached_tail {
            if row.lsn > need.after_lsn {
                out.push(RoomOutbound::CommittedPair {
                    offer: wal_row_to_server_offer(row, self.room.codec, self.room.schema),
                    raw: row.raw.clone(),
                });
            }
        }
        out
    }

    /// Relay an ephemeral `PRESENCE` frame to other open subscribers, shedding first on congestion.
    pub fn handle_presence(&mut self, sender_session: Uuid, presence: PresencePayload) {
        if self.room.restore_fenced {
            return;
        }
        let cap = self.subscriber_queue_cap;
        for (&sid, sub) in &mut self.subscribers {
            if sid != sender_session && !sub.closed {
                sub.push_presence(presence.clone(), cap);
            }
        }
    }

    /// Drain all queued outbound messages for `session_id`.
    pub fn drain_subscriber(&mut self, session_id: Uuid) -> Vec<RoomOutbound> {
        let Some(sub) = self.subscribers.get_mut(&session_id) else {
            return Vec::new();
        };
        sub.queue.drain(..).collect()
    }

    pub fn subscriber(&self, session_id: Uuid) -> Option<&SubscriberState> {
        self.subscribers.get(&session_id)
    }

    /// Run verified full compaction at the current room head (preserving active epoch and
    /// any rows appended above `H`).
    pub fn compact_full(
        &mut self,
        rng: &dyn SecureRandom,
        cfg: CompactionConfig,
    ) -> Result<FullCompactionResult, WireErrorCode> {
        let at_lsn = self.room.head_lsn;
        let res = run_full_compaction(
            &self.wal,
            &self.blobs,
            &self.cipher_key,
            rng,
            self.caps,
            &self.room,
            self.engine.as_mut(),
            at_lsn,
            self.peer_hwm.clone(),
            cfg,
        )?;
        self.room.prev_checkpoint_id = self.room.checkpoint_id;
        self.room.checkpoint_id = Some(res.checkpoint.checkpoint_id);
        self.room.floor_lsn = at_lsn;
        self.active_checkpoint_record = res.checkpoint.clone();
        self.floor_checkpoint = self
            .engine
            .checkpoint(Cut::Full)
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        if cfg.prune_covered_hot_rows {
            self.cached_tail.retain(|r| r.lsn > at_lsn);
        }
        Ok(res)
    }

    /// Execute an explicit shallow history cut, advancing `epoch` and `writer_fence` and
    /// immediately issuing `RESET` to every connected old-epoch subscriber.
    pub fn compact_shallow(
        &mut self,
        rng: &dyn SecureRandom,
        cut_frontier: Vec<u8>,
    ) -> Result<ShallowTransitionResult, WireErrorCode> {
        let at_lsn = self.room.head_lsn;
        let res = run_shallow_epoch_transition(
            &self.wal,
            &self.blobs,
            &self.cipher_key,
            rng,
            self.caps,
            &self.room,
            self.engine.as_mut(),
            at_lsn,
            cut_frontier,
            self.peer_hwm.clone(),
        )?;

        self.room.prev_checkpoint_id = self.room.checkpoint_id;
        self.room.checkpoint_id = Some(res.shallow_checkpoint.checkpoint_id);
        self.room.epoch = res.new_epoch;
        self.room.writer_fence = res.new_fence;
        self.lease.writer_fence = res.new_fence;
        self.room.floor_lsn = at_lsn;
        self.active_checkpoint_record = res.shallow_checkpoint.clone();
        self.cached_tail.retain(|r| r.lsn > at_lsn);

        // Reload live engine on the new shallow checkpoint & epoch.
        self.reload_engine_from_durable()?;

        // Send RESET and close every connected old-epoch session.
        for sub in self.subscribers.values_mut() {
            if !sub.closed && sub.epoch < res.new_epoch {
                sub.force_close(
                    WireErrorCode::StaleEpoch,
                    Some(FrameBody::Reset(res.reset.clone())),
                );
            }
        }
        Ok(res)
    }

    fn reload_engine_from_durable(&mut self) -> Result<(), WireErrorCode> {
        let fresh_room = self
            .wal
            .load_room(self.scope)?
            .ok_or(WireErrorCode::Denied)?;
        let cp_id = fresh_room
            .checkpoint_id
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        let cp_rec = self
            .wal
            .load_checkpoint(self.scope, cp_id)?
            .ok_or(WireErrorCode::CorruptCheckpoint)?;
        let prev_rec = match fresh_room.prev_checkpoint_id {
            Some(pid) => self.wal.load_checkpoint(self.scope, pid)?,
            None => None,
        };
        let (loaded_rec, floor_cp, _) = load_verified_with_fallback(
            &self.blobs,
            &self.cipher_key,
            self.scope,
            &cp_rec,
            prev_rec.as_ref(),
            fresh_room.codec,
            fresh_room.manifest_digest,
            self.caps,
        )
        .map_err(|_| WireErrorCode::CorruptCheckpoint)?;

        let mut fresh_engine = open_engine(
            EngineConfig {
                doc_id: self.scope.doc_id,
                codec: fresh_room.codec,
                schema: fresh_room.schema,
                epoch: fresh_room.epoch,
                peer: PeerId(2),
                manifest: fresh_room.manifest_digest,
            },
            self.caps,
        )
        .map_err(|_| WireErrorCode::CodecMismatch)?;
        if !floor_cp.snapshot.is_empty() {
            fresh_engine
                .restore(&floor_cp)
                .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        }
        let tail = self.wal.read_tail(
            self.scope,
            loaded_rec.at_lsn,
            Some(fresh_room.head_lsn),
            &self.cipher_key,
        )?;
        for row in &tail {
            if row.epoch == fresh_room.epoch {
                fresh_engine
                    .import(&row.raw)
                    .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
            }
        }
        self.room = fresh_room;
        self.active_checkpoint_record = loaded_rec;
        self.floor_checkpoint = floor_cp;
        self.engine = fresh_engine;
        self.cached_tail = tail;
        Ok(())
    }
}

fn wal_row_to_server_offer(row: &WalChangeRow, codec: Codec, schema: u16) -> OfferMetadata {
    OfferMetadata {
        op_id: row.op_id,
        peer: row.peer,
        base: Stamp {
            codec,
            schema,
            epoch: row.epoch,
            vector: row.base_vector.clone(),
            frontier: row.base_frontier.clone(),
        },
        intent_json: row.intent_json.clone(),
        bytes: row.raw.len() as u32,
        sha256: row.raw_sha256,
        lsn: Some(row.lsn),
        actor: Some(row.actor_id),
        policy_rev: row.policy_rev,
    }
}
