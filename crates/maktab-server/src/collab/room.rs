//! Authoritative single-writer collaboration room actor (`S05-02`).
//!
//! - Loads on demand from the last verified checkpoint (falling back to the previous
//!   verified checkpoint on corruption; never opening an empty room) plus committed WAL tail,
//!   enforcing identical strict LSN continuity and epoch matching on open and reload.
//! - Holds a 15-second database-clock lease renewed every 5 seconds with a monotonic
//!   `writer_fence`; stale writers can never advance head.
//! - Freezes a catch-up boundary on `HELLO`, replays missing committed pairs in bounded pages
//!   in LSN order, and drains buffered events without gaps or duplicates.
//! - Bounds outbound memory per subscriber (`DEFAULT_SUBSCRIBER_MAX_BYTES`) and across the
//!   room (`DEFAULT_ROOM_MAX_OUTBOUND_BYTES`), sharing broadcast payloads via `Arc`, shedding
//!   `PRESENCE` first, advancing resumable cursors only on confirmed delivery, and
//!   unregistering closed sockets immediately.
//! - Immediately cuts off open and idle connections when permissions, ACL generation,
//!   restore generation, trash status, or restore fences change, failing closed on any
//!   database read error (within `ACCESS_RECHECK_INTERVAL_MS` for idle sockets).
//! - Marks durable outbox events dispatched ONLY after an [`OutboxConsumer`] accepts them.

use crate::collab::admission::{
    admit_offer_pair, authorize_session_for_room_at, validate_uploaded_checkpoint,
    AdmissionOutcome, AuthenticatedSession, RoomPolicyGuard,
};
use crate::collab::checkpoint::{
    load_verified_with_fallback, CheckpointBlobStore, CheckpointRecord, RoomScope,
};
use crate::collab::compactor::{
    prepare_full_compaction_snapshot, publish_prepared_full_snapshot, run_shallow_epoch_transition,
    CompactionConfig, FullCompactionResult, PreparedFullSnapshot, ShallowTransitionResult,
};
use crate::collab::crypto::RoomCipherKey;
use crate::collab::wal::{
    AcquiredLease, OutboxRow, PeerHighWater, RenewedLease, RoomRow, RoomWalStore, WalChangeRow,
};
use maktab_collab::engine::{CollabEngine, EngineCapabilities, EngineConfig};
use maktab_collab::open_engine;
use maktab_collab::semantic::SemanticDoc;
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    Admission, Checkpoint, Codec, Cut, ErrorPayload, FrameBody, HelloPayload, NeedPayload,
    NeedReason, OfferMetadata, PeerId, PresencePayload, ResetPayload, ResetReason, SnapshotPayload,
    Stamp, WelcomePayload, WireErrorCode, WireLimits, HEARTBEAT_INTERVAL_MS, ROOM_LEASE_MS,
};
use maktab_protocol::ActorId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

mod history;
pub use history::CellConflict;

/// Default maximum durable outbound events queued per subscriber before disconnecting the
/// lagging consumer with a resumable cursor.
pub const DEFAULT_SUBSCRIBER_QUEUE_CAP: usize = 256;

/// Default maximum outbound bytes buffered per subscriber (2 MiB).
pub const DEFAULT_SUBSCRIBER_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Default maximum total outbound bytes buffered across all subscribers in one room (16 MiB).
pub const DEFAULT_ROOM_MAX_OUTBOUND_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum committed pairs returned in one `HELLO` / `NEED` replay page.
pub const DEFAULT_REPLAY_PAGE_LIMIT: usize = 64;

/// Default maximum total raw bytes returned in one `HELLO` / `NEED` replay page (512 KiB).
pub const DEFAULT_REPLAY_PAGE_BYTES: usize = 512 * 1024;

/// Maximum interval (1 second) between periodic access/restore-fence/trash rechecks so idle
/// connections belonging to revoked users are cut off promptly without waiting for traffic.
pub const ACCESS_RECHECK_INTERVAL_MS: u64 = 1_000;
/// Minimum monotonic interval between web-session `idle_until` renewal writes (`A1`).
pub const SESSION_TOUCH_THROTTLE_MS: u64 = 60_000;

/// Durable downstream consumer for committed `collab_outbox` domain events (`S05-02`).
///
/// Implementations MUST deduplicate by `event.event_id` so redeliveries after a crash
/// between delivery and `mark_outbox_dispatched` never duplicate side effects.
pub trait OutboxConsumer: Send + Sync {
    /// Durably accept `event`. Only when this returns `Ok(())` may the room mark
    /// `event.event_id` as dispatched in PostgreSQL.
    fn accept_event(&self, scope: RoomScope, event: &OutboxRow) -> Result<(), WireErrorCode>;
}

/// Deduplicating in-memory [`OutboxConsumer`] test double with fault injection.
#[derive(Default)]
pub struct InMemoryOutboxConsumer {
    inner: Mutex<InMemoryOutboxConsumerInner>,
}

#[derive(Default)]
struct InMemoryOutboxConsumerInner {
    accepted_ids: BTreeSet<Uuid>,
    delivered_events: Vec<OutboxRow>,
    fail_next: bool,
    total_attempts: u64,
}

impl InMemoryOutboxConsumer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fail_next(&self, fail: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fail_next = fail;
    }

    pub fn accepted_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .delivered_events
            .len()
    }

    pub fn accepted_ids(&self) -> BTreeSet<Uuid> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accepted_ids
            .clone()
    }

    pub fn total_attempts(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .total_attempts
    }
}

impl OutboxConsumer for InMemoryOutboxConsumer {
    fn accept_event(&self, _scope: RoomScope, event: &OutboxRow) -> Result<(), WireErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.total_attempts = g.total_attempts.saturating_add(1);
        if g.fail_next {
            g.fail_next = false;
            return Err(WireErrorCode::Unavailable);
        }
        if g.accepted_ids.insert(event.event_id) {
            g.delivered_events.push(event.clone());
        }
        Ok(())
    }
}

/// One outbound message enqueued for a connected subscriber session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoomOutbound {
    Control(FrameBody),
    CommittedPair {
        offer: Arc<OfferMetadata>,
        raw: Arc<[u8]>,
    },
    /// Server-initiated close after revocation, restore fence, shallow reset, or lag eviction.
    Close {
        code: WireErrorCode,
        resumable_lsn: u64,
    },
}

impl RoomOutbound {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::Control(FrameBody::Presence(p)) => {
                128 + p.focus.len()
                    + p.selection.as_ref().map_or(0, Vec::len)
                    + p.ghost.as_ref().map_or(0, Vec::len)
                    + p.viewport.as_ref().map_or(0, Vec::len)
            }
            Self::Control(_) => 256,
            Self::CommittedPair { offer, raw } => 128 + offer.intent_json.len() + raw.len(),
            Self::Close { .. } => 64,
        }
    }
}

/// Fingerprint of user-driven presence fields (`focus`, `selection`, `ghost`, `viewport`,
/// `following`) used to distinguish real user input from automatic heartbeat/tick presence (`A1`).
#[derive(Clone, Debug, Eq, PartialEq)]
struct PresenceInputFingerprint {
    focus: String,
    selection: Option<Vec<u8>>,
    ghost: Option<Vec<u8>>,
    viewport: Option<Vec<u8>>,
    following: Option<Uuid>,
}

impl PresenceInputFingerprint {
    fn from_payload(p: &PresencePayload) -> Self {
        Self {
            focus: p.focus.clone(),
            selection: p.selection.clone(),
            ghost: p.ghost.clone(),
            viewport: p.viewport.clone(),
            following: p.following,
        }
    }

    fn has_user_input(&self) -> bool {
        !self.focus.is_empty()
            || self.selection.as_ref().is_some_and(|v| !v.is_empty())
            || self.ghost.as_ref().is_some_and(|v| !v.is_empty())
            || self.viewport.as_ref().is_some_and(|v| !v.is_empty())
            || self.following.is_some()
    }
}

/// Active subscriber state inside a live [`RoomActor`].
#[derive(Clone, Debug)]
pub struct SubscriberState {
    pub session: AuthenticatedSession,
    pub epoch: u32,
    /// Last LSN confirmed delivered to the socket (NEVER bumped merely on enqueue).
    pub last_delivered_lsn: u64,
    pub closed: bool,
    pub close_reason: Option<WireErrorCode>,
    pub queue: VecDeque<RoomOutbound>,
    pub queued_bytes: usize,
    pub dropped_presence: u64,
    last_session_touch_mono_ms: Option<u64>,
    last_presence_input: Option<PresenceInputFingerprint>,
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
            queued_bytes: 0,
            dropped_presence: 0,
            last_session_touch_mono_ms: None,
            last_presence_input: None,
        }
    }

    fn shed_presence(&mut self) -> usize {
        let mut freed = 0usize;
        let before = self.queue.len();
        self.queue.retain(|msg| {
            if matches!(msg, RoomOutbound::Control(FrameBody::Presence(_))) {
                freed = freed.saturating_add(msg.approx_bytes());
                false
            } else {
                true
            }
        });
        self.dropped_presence = self
            .dropped_presence
            .saturating_add((before - self.queue.len()) as u64);
        self.queued_bytes = self.queued_bytes.saturating_sub(freed);
        freed
    }

    fn push_presence(
        &mut self,
        presence: PresencePayload,
        max_queue: usize,
        max_bytes: usize,
        room_at_pressure: bool,
    ) -> usize {
        if self.closed {
            return 0;
        }
        let item = RoomOutbound::Control(FrameBody::Presence(presence));
        let item_bytes = item.approx_bytes();
        // Shed presence first whenever the subscriber queue is >= 50% capacity/bytes or room is under pressure.
        if room_at_pressure
            || self.queue.len() >= (max_queue / 2).max(1)
            || self.queued_bytes.saturating_add(item_bytes) > (max_bytes / 2).max(item_bytes)
        {
            self.dropped_presence = self.dropped_presence.saturating_add(1);
            return 0;
        }
        self.queued_bytes = self.queued_bytes.saturating_add(item_bytes);
        self.queue.push_back(item);
        item_bytes
    }

    fn push_durable(&mut self, item: RoomOutbound, max_queue: usize, max_bytes: usize) -> isize {
        if self.closed {
            return 0;
        }
        let item_bytes = item.approx_bytes();
        let mut delta: isize = 0;

        // Shed queued presence frames first before considering lag eviction.
        if self.queue.len() >= max_queue || self.queued_bytes.saturating_add(item_bytes) > max_bytes
        {
            let freed = self.shed_presence();
            delta -= freed as isize;
        }
        if self.queue.len() >= max_queue || self.queued_bytes.saturating_add(item_bytes) > max_bytes
        {
            // Disconnect lagging consumer cleanly with its TRUE confirmed delivered cursor.
            let old_bytes = self.queued_bytes;
            self.queue.clear();
            self.queued_bytes = 0;
            self.closed = true;
            self.close_reason = Some(WireErrorCode::RateLimited);
            let close_msg = RoomOutbound::Close {
                code: WireErrorCode::RateLimited,
                resumable_lsn: self.last_delivered_lsn,
            };
            let close_bytes = close_msg.approx_bytes();
            self.queued_bytes = close_bytes;
            self.queue.push_back(close_msg);
            return delta - old_bytes as isize + close_bytes as isize;
        }
        self.queued_bytes = self.queued_bytes.saturating_add(item_bytes);
        self.queue.push_back(item);
        delta + item_bytes as isize
    }

    fn force_close(&mut self, code: WireErrorCode, error_frame: Option<FrameBody>) -> isize {
        if self.closed {
            return 0;
        }
        let old_bytes = self.queued_bytes;
        self.queue.clear();
        self.queued_bytes = 0;
        let mut added = 0usize;
        if let Some(frame) = error_frame {
            let msg = RoomOutbound::Control(frame);
            added = added.saturating_add(msg.approx_bytes());
            self.queue.push_back(msg);
        }
        self.closed = true;
        self.close_reason = Some(code);
        let close_msg = RoomOutbound::Close {
            code,
            resumable_lsn: self.last_delivered_lsn,
        };
        added = added.saturating_add(close_msg.approx_bytes());
        self.queue.push_back(close_msg);
        self.queued_bytes = added;
        added as isize - old_bytes as isize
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
    subscriber_max_bytes: usize,
    room_max_outbound_bytes: usize,
    room_queued_bytes: usize,
    replay_page_limit: usize,
    replay_page_bytes: usize,
    access_recheck_interval_ms: u64,
    last_access_recheck_ms: u64,
    last_db_now_ms: u64,
    last_db_mono_ms: u64,
    writes_frozen: bool,
    recovered_from_fallback: bool,
    pending_outbox_events: Vec<Uuid>,
}

impl<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard> RoomActor<W, B, P> {
    /// Load a room from durable storage:
    /// 1. Acquire the database-clock writer lease (`ROOM_LEASE_MS`).
    /// 2. Load the latest verified checkpoint (falling back to the previous verified
    ///    checkpoint if the latest blob is corrupt; failing closed if both fail — NEVER
    ///    opening an empty room).
    /// 3. Replay committed WAL rows above the loaded checkpoint in strict ascending LSN
    ///    order, rejecting gaps, pending dependencies, or unexpected epochs.
    /// 4. Record any undispatched outbox rows from a prior crash (leaving them undispatched
    ///    in the WAL until an [`OutboxConsumer`] accepts them via [`Self::dispatch_pending_outbox`]).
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
        let mut room = wal.load_room(scope)?.ok_or(WireErrorCode::Denied)?;
        if room.restore_fenced {
            return Err(WireErrorCode::Unavailable);
        }
        if room.is_vault || room.trashed {
            return Err(WireErrorCode::Denied);
        }

        let (loaded_rec, floor_cp, used_fallback, engine, tail, peer_hwm) =
            load_and_replay_room_state(&wal, &blobs, &cipher_key, scope, &room, caps)?;
        // D10: When fallback loads an earlier verified checkpoint, align both `floor_lsn`
        // and `checkpoint_id` on the active room view with `loaded_rec` so stale-epoch RESET
        // and catch-up paths never point clients at a known-corrupt checkpoint!
        if used_fallback || loaded_rec.at_lsn < room.floor_lsn {
            room.floor_lsn = loaded_rec.at_lsn;
            room.checkpoint_id = Some(loaded_rec.checkpoint_id);
        }

        // Load undispatched outbox events WITHOUT marking them dispatched until a durable
        // consumer explicitly accepts them!
        let undispatched: Vec<OutboxRow> = wal.read_undispatched_outbox(scope, &cipher_key)?;
        let pending_outbox_events = undispatched.into_iter().map(|ev| ev.event_id).collect();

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
            subscriber_max_bytes: DEFAULT_SUBSCRIBER_MAX_BYTES,
            room_max_outbound_bytes: DEFAULT_ROOM_MAX_OUTBOUND_BYTES,
            room_queued_bytes: 0,
            replay_page_limit: DEFAULT_REPLAY_PAGE_LIMIT,
            replay_page_bytes: DEFAULT_REPLAY_PAGE_BYTES,
            access_recheck_interval_ms: ACCESS_RECHECK_INTERVAL_MS,
            last_access_recheck_ms: 0,
            last_db_now_ms: 0,
            last_db_mono_ms: 0,
            writes_frozen: false,
            recovered_from_fallback: used_fallback,
            pending_outbox_events,
        })
    }

    pub fn set_subscriber_queue_cap(&mut self, cap: usize) {
        self.subscriber_queue_cap = cap.max(1);
    }

    pub fn set_outbound_byte_budgets(&mut self, per_subscriber: usize, per_room: usize) {
        self.subscriber_max_bytes = per_subscriber.max(256);
        self.room_max_outbound_bytes = per_room.max(self.subscriber_max_bytes);
    }

    pub fn set_replay_page_limits(&mut self, max_pairs: usize, max_bytes: usize) {
        self.replay_page_limit = max_pairs.max(1);
        self.replay_page_bytes = max_bytes.max(1024);
    }

    pub fn set_access_recheck_interval_ms(&mut self, interval_ms: u64) {
        self.access_recheck_interval_ms = interval_ms.max(1);
    }

    /// Rotate the room's active workspace data-encryption key while keeping prior keys
    /// in `new_key` so historical checkpoints, WAL rows, and outbox events stay readable.
    pub fn rotate_cipher_key(&mut self, new_key: RoomCipherKey) {
        self.cipher_key = new_key;
    }

    pub fn cipher_key(&self) -> &RoomCipherKey {
        &self.cipher_key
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

    pub fn pending_outbox_events(&self) -> &[Uuid] {
        &self.pending_outbox_events
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    pub fn room_queued_bytes(&self) -> usize {
        self.room_queued_bytes
    }

    pub fn active_checkpoint_record(&self) -> &CheckpointRecord {
        &self.active_checkpoint_record
    }

    pub fn load_peer_hwm(&self, peer: PeerId) -> Result<PeerHighWater, WireErrorCode> {
        self.wal.load_peer_hwm(self.scope, peer)
    }

    pub fn stamp(&self) -> Stamp {
        self.engine.stamp()
    }

    pub fn project(&self) -> Result<SemanticDoc, WireErrorCode> {
        self.engine
            .project()
            .map_err(|_| WireErrorCode::CorruptCheckpoint)
    }

    /// Deliver all undispatched outbox events to `consumer` in LSN order, marking each event
    /// dispatched in the WAL ONLY AFTER `consumer.accept_event` returns `Ok(())`.
    pub fn dispatch_pending_outbox(
        &mut self,
        consumer: &dyn OutboxConsumer,
    ) -> Result<Vec<Uuid>, WireErrorCode> {
        let rows = self
            .wal
            .read_undispatched_outbox(self.scope, &self.cipher_key)?;
        let mut dispatched = Vec::new();
        for row in rows {
            consumer.accept_event(self.scope, &row)?;
            self.wal.mark_outbox_dispatched(self.scope, row.event_id)?;
            dispatched.push(row.event_id);
        }
        self.pending_outbox_events
            .retain(|id| !dispatched.contains(id));
        Ok(dispatched)
    }

    /// Renew the room's database-clock writer lease (called every 5 seconds).
    /// Also syncs live `acl_generation` and `restore_generation` and cuts off stale sessions.
    pub fn renew_lease(&mut self) -> Result<RenewedLease, WireErrorCode> {
        let renewed = self.wal.renew_lease(
            self.scope,
            self.lease.owner,
            self.lease.writer_fence,
            ROOM_LEASE_MS,
        )?;
        self.lease.lease_until_ms = renewed.lease_until_ms;
        self.lease.acl_generation = renewed.acl_generation;
        self.lease.restore_generation = renewed.restore_generation;
        let acl_changed = renewed.acl_generation != self.room.acl_generation;
        let restore_changed = renewed.restore_generation != self.room.restore_generation;
        self.room.acl_generation = renewed.acl_generation;
        self.room.restore_generation = renewed.restore_generation;
        if acl_changed || restore_changed {
            self.cut_off_stale_sessions();
        }
        Ok(renewed)
    }

    /// Refresh live room ACL/restore-fence/trash/deletion state from the WAL store and
    /// immediately cut off any open subscriber whose authorization, restore generation,
    /// item state, or deleted-item status is no longer valid. Fails closed on any store
    /// read error or permanently deleted item, cutting off all open sessions immediately.
    pub fn sync_access_from_store(&mut self) -> Result<usize, WireErrorCode> {
        let fresh = match self.wal.load_room(self.scope) {
            Ok(Some(row)) => row,
            Ok(None) => {
                self.cut_off_all(WireErrorCode::Denied);
                return Err(WireErrorCode::Denied);
            }
            Err(code) => {
                self.cut_off_all(code);
                return Err(code);
            }
        };
        let acl_changed = fresh.acl_generation != self.room.acl_generation;
        let restore_changed = fresh.restore_generation != self.room.restore_generation;
        let fenced = fresh.restore_fenced;
        let trashed = fresh.trashed;
        self.room.acl_generation = fresh.acl_generation;
        self.room.restore_generation = fresh.restore_generation;
        self.room.restore_fenced = fresh.restore_fenced;
        self.room.trashed = fresh.trashed;
        self.room.policy_rev = fresh.policy_rev;

        if fenced {
            return Ok(self.cut_off_all(WireErrorCode::Unavailable));
        }
        if trashed || fresh.is_vault {
            return Ok(self.cut_off_all(WireErrorCode::Denied));
        }
        if acl_changed || restore_changed {
            return Ok(self.cut_off_stale_sessions());
        }
        Ok(0)
    }

    /// Verify one subscriber's live membership deadline and required backing login session
    /// against the authoritative DATABASE clock (`A1`, `A3`, `A5`). Replaces the cached
    /// deadline with the fresh database value so renewed `idle_until` or extended memberships
    /// take effect immediately instead of latching.
    fn verify_subscriber_actor_access(&mut self, session_id: Uuid) -> Result<(), WireErrorCode> {
        let (actor_id, auth_session) = {
            let Some(sub) = self.subscribers.get(&session_id) else {
                return Err(WireErrorCode::Revoked);
            };
            if sub.closed {
                return Err(sub.close_reason.unwrap_or(WireErrorCode::Revoked));
            }
            (sub.session.actor_id, sub.session.auth_session)
        };
        let state = match self
            .wal
            .check_actor_access(self.scope, actor_id, auth_session)
        {
            Ok(st) => st,
            Err(code) => {
                self.cut_off_all(code);
                return Err(code);
            }
        };
        self.last_db_now_ms = state.now_ms;
        self.apply_actor_access_state(session_id, state)
    }

    fn apply_actor_access_state(
        &mut self,
        session_id: Uuid,
        state: crate::collab::wal::ActorAccessState,
    ) -> Result<(), WireErrorCode> {
        if !state.allowed
            || state
                .effective_expires_at_ms
                .is_some_and(|exp| state.now_ms >= exp)
        {
            let code = state.deny_code.unwrap_or(WireErrorCode::Revoked);
            self.revoke_single_subscriber(session_id, code);
            return Err(code);
        }
        if let Some(sub) = self.subscribers.get_mut(&session_id) {
            // A1(a): Replace (do not latch) with the fresh DB deadline so renewed `idle_until`
            // or an extended membership takes effect immediately!
            sub.session.sync_deadline(state.effective_expires_at_ms);
        }
        Ok(())
    }

    fn maybe_touch_web_session(&mut self, session_id: Uuid, mono_now_ms: u64) {
        let Some((actor_id, web_sid, last_touch)) =
            self.subscribers.get(&session_id).and_then(|s| {
                if s.closed {
                    return None;
                }
                match s.session.auth_session {
                    crate::collab::admission::AuthSessionRef::WebSession(wid) if !wid.is_nil() => {
                        Some((s.session.actor_id, wid, s.last_session_touch_mono_ms))
                    }
                    _ => None,
                }
            })
        else {
            return;
        };
        if let Some(prev) = last_touch {
            if mono_now_ms.saturating_sub(prev) < SESSION_TOUCH_THROTTLE_MS {
                return;
            }
        }
        if let Ok(new_idle_opt) = self.wal.touch_web_session(self.scope, actor_id, web_sid) {
            if let Some(sub) = self.subscribers.get_mut(&session_id) {
                sub.last_session_touch_mono_ms = Some(mono_now_ms);
                if let Some(new_idle) = new_idle_opt {
                    if sub.session.expires_at_ms.is_some_and(|cur| new_idle > cur) {
                        // Refresh cached deadline conservatively only when DB extended idle_until
                        // (next recheck syncs exact least(member_exp, idle_until, absolute_until)).
                        sub.session.expires_at_ms = Some(new_idle);
                    }
                }
            }
        }
    }

    fn revoke_single_subscriber(&mut self, session_id: Uuid, code: WireErrorCode) -> bool {
        let retryable = matches!(
            code,
            WireErrorCode::Unavailable | WireErrorCode::SessionExpired
        );
        let delta = if let Some(sub) = self.subscribers.get_mut(&session_id) {
            if sub.closed {
                return false;
            }
            if code != WireErrorCode::SessionExpired {
                sub.session.revoked = true;
            }
            sub.force_close(
                code,
                Some(FrameBody::Error(ErrorPayload {
                    op_id: None,
                    code,
                    retryable,
                    policy_rev: Some(self.room.policy_rev),
                })),
            )
        } else {
            return false;
        };
        self.apply_room_bytes_delta(delta);
        true
    }

    /// Server event-loop hook called periodically with monotonic `mono_now_ms` (`A4`, `A5`).
    ///
    /// Guarantees that even completely idle open connections are rechecked against the
    /// regional primary within `access_recheck_interval_ms` (default 1 s) using ONE batched
    /// query for all connected subscribers (never O(N) queries), comparing deadlines strictly
    /// against database Unix time (never monotonic `mono_now_ms`).
    pub fn tick_access_recheck(&mut self, mono_now_ms: u64) -> Result<usize, WireErrorCode> {
        if self.last_access_recheck_ms != 0
            && mono_now_ms.saturating_sub(self.last_access_recheck_ms)
                < self.access_recheck_interval_ms
        {
            return Ok(0);
        }
        self.last_access_recheck_ms = mono_now_ms;
        let mut closed = self.sync_access_from_store()?;
        let open_entries: Vec<(Uuid, ActorId, crate::collab::admission::AuthSessionRef)> = self
            .subscribers
            .iter()
            .filter(|(_, s)| !s.closed)
            .map(|(&id, s)| (id, s.session.actor_id, s.session.auth_session))
            .collect();
        if open_entries.is_empty() {
            return Ok(closed);
        }
        let checks: Vec<(ActorId, crate::collab::admission::AuthSessionRef)> = open_entries
            .iter()
            .map(|&(_, actor, auth)| (actor, auth))
            .collect();
        let states = match self.wal.check_actors_access_batch(self.scope, &checks) {
            Ok(st) => st,
            Err(code) => {
                self.cut_off_all(code);
                return Err(code);
            }
        };
        if states.len() != open_entries.len() {
            self.cut_off_all(WireErrorCode::Unavailable);
            return Err(WireErrorCode::Unavailable);
        }
        if let Some(first) = states.first() {
            self.last_db_now_ms = first.now_ms;
            self.last_db_mono_ms = mono_now_ms;
        }
        for ((sid, _, _), st) in open_entries.into_iter().zip(states) {
            if self.apply_actor_access_state(sid, st).is_err() {
                closed += 1;
            }
        }
        Ok(closed)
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
        let mut total_delta: isize = 0;
        for sub in self.subscribers.values_mut() {
            if sub.closed {
                continue;
            }
            let targeted = target_actor.is_none_or(|a| sub.session.actor_id == a);
            let stale = sub.session.acl_generation != new_acl_generation
                || sub.session.restore_generation != new_restore_generation;
            if targeted && stale {
                sub.session.revoked = true;
                total_delta += sub.force_close(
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
        self.apply_room_bytes_delta(total_delta);
        closed
    }

    /// Immediately cut off all open sessions (e.g., workspace/identity restore fence or trash).
    pub fn cut_off_all(&mut self, code: WireErrorCode) -> usize {
        let mut closed = 0usize;
        let mut total_delta: isize = 0;
        for sub in self.subscribers.values_mut() {
            if !sub.closed {
                sub.session.revoked = true;
                total_delta += sub.force_close(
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
        self.apply_room_bytes_delta(total_delta);
        closed
    }

    /// Unregister a closed or disconnected socket immediately and reclaim its queued memory.
    pub fn disconnect_subscriber(&mut self, session_id: Uuid) -> bool {
        if let Some(sub) = self.subscribers.remove(&session_id) {
            self.room_queued_bytes = self.room_queued_bytes.saturating_sub(sub.queued_bytes);
            true
        } else {
            false
        }
    }

    fn cut_off_stale_sessions(&mut self) -> usize {
        let acl = self.room.acl_generation;
        let restore = self.room.restore_generation;
        self.on_access_change(acl, restore, None)
    }

    fn apply_room_bytes_delta(&mut self, delta: isize) {
        if delta >= 0 {
            self.room_queued_bytes = self.room_queued_bytes.saturating_add(delta as usize);
        } else {
            self.room_queued_bytes = self.room_queued_bytes.saturating_sub(delta.unsigned_abs());
        }
    }

    /// Negotiate a client `HELLO`, freeze a catch-up boundary, and enqueue `WELCOME`,
    /// `SNAPSHOT` (when behind `floor_lsn`), or a bounded page of ordered committed pairs
    /// through the frozen boundary. Sends `RESET` on stale epoch and fails closed if live
    /// access state cannot be verified from the database.
    pub fn handle_hello(
        &mut self,
        session: AuthenticatedSession,
        client_epoch: u32,
        hello: &HelloPayload,
    ) -> Vec<RoomOutbound> {
        if let Err(code) = self.sync_access_from_store() {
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
        let mut session = session;
        let actor_state =
            match self
                .wal
                .check_actor_access(self.scope, session.actor_id, session.auth_session)
            {
                Ok(st) => st,
                Err(code) => {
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
            };
        self.last_db_now_ms = actor_state.now_ms;
        session.sync_deadline(actor_state.effective_expires_at_ms);
        let auth_check = if !actor_state.allowed {
            Err(actor_state.deny_code.unwrap_or(WireErrorCode::Revoked))
        } else {
            authorize_session_for_room_at(&session, &self.room, false, Some(actor_state.now_ms))
        };
        if let Err(code) = auth_check {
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
                    retryable: matches!(
                        code,
                        WireErrorCode::Unavailable | WireErrorCode::SessionExpired
                    ),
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

        // Stale non-zero epoch triggers RESET immediately, pointing strictly at the
        // currently verified `active_checkpoint_record` (and its matching `at_lsn`), NEVER
        // at a known-corrupt `room.checkpoint_id` (D10).
        if client_epoch != 0 && client_epoch != self.room.epoch {
            let cp_id = self.active_checkpoint_record.checkpoint_id;
            let reset_floor_lsn = self.active_checkpoint_record.at_lsn;
            tracing::info!(
                name: "epoch.reset",
                codec = self.room.codec.as_str(),
                epoch = u64::from(self.room.epoch),
                lsn = reset_floor_lsn,
                outcome = "rejected",
                reason = "stale_epoch",
            );
            return vec![RoomOutbound::Control(FrameBody::Reset(ResetPayload {
                reason: ResetReason::StaleEpoch,
                current_epoch: self.room.epoch,
                checkpoint_id: cp_id,
                floor_lsn: reset_floor_lsn,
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
                && !self.floor_checkpoint.snapshot.is_empty()
                && self.active_checkpoint_record.stamp.vector != hello.vector)
        {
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

        // Paged replay of contiguous committed tail in LSN order up to the frozen boundary.
        let (page, delivered) = self.build_replay_page(replay_from, Some(boundary_lsn));
        out.extend(page);
        if delivered < boundary_lsn {
            out.push(RoomOutbound::Control(FrameBody::Need(NeedPayload {
                after_lsn: boundary_lsn,
                vector: head_stamp.vector,
                reason: NeedReason::MissingTail,
            })));
        }

        // Register live subscriber starting at `delivered` (replacing any stale prior entry).
        self.disconnect_subscriber(session.session_id);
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
    /// promoting the live room engine, emitting `ACK`, and broadcasting shared payloads
    /// to all active subscribers.
    ///
    /// Fails closed if live access state cannot be verified from the database or if writes
    /// are frozen for a shallow epoch transition.
    pub fn handle_client_offer(
        &mut self,
        session_id: Uuid,
        offer: &OfferMetadata,
        raw: &[u8],
        peer_counter: u64,
        rng: &dyn SecureRandom,
    ) -> Vec<RoomOutbound> {
        let mono_now = self.last_access_recheck_ms;
        self.handle_client_offer_at(session_id, offer, raw, peer_counter, mono_now, rng)
    }

    pub fn handle_client_offer_at(
        &mut self,
        session_id: Uuid,
        offer: &OfferMetadata,
        raw: &[u8],
        peer_counter: u64,
        mono_now_ms: u64,
        rng: &dyn SecureRandom,
    ) -> Vec<RoomOutbound> {
        if let Err(code) = self.sync_access_from_store() {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code,
                retryable: code == WireErrorCode::Unavailable,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
        if let Err(code) = self.verify_subscriber_actor_access(session_id) {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code,
                retryable: matches!(
                    code,
                    WireErrorCode::Unavailable | WireErrorCode::SessionExpired
                ),
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
        if self.writes_frozen {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code: WireErrorCode::Unavailable,
                retryable: true,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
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

        // The writer reads what is there by now, and sees that this is not needed any more.
        if self.outrun(&head_cp, offer, session.actor_id) {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: Some(offer.op_id),
                code: WireErrorCode::Protected,
                retryable: true,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }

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
                self.promote(session.actor_id, offer, raw, lsn);

                // A1(b): Accepted edit is real user activity -> renew web session idle_until
                // (throttled to ~60 s, never past absolute_until or for revoked sessions).
                self.maybe_touch_web_session(session_id, mono_now_ms);

                // Record outbox event as pending delivery (NEVER mark dispatched until a durable
                // consumer accepts it via `dispatch_pending_outbox`).
                if let Some(ev_id) = outcome.outbox_event_id {
                    self.pending_outbox_events.push(ev_id);
                }

                // Zero-copy broadcast of committed pair via `Arc` to all open subscribers,
                // enforcing both per-subscriber and room-wide outbound byte budgets.
                if let (Some(b_offer), Some(b_raw)) =
                    (outcome.broadcast_offer, outcome.broadcast_raw)
                {
                    let shared_offer = Arc::new(b_offer);
                    let shared_raw: Arc<[u8]> = Arc::from(b_raw);
                    self.broadcast_committed_pair(shared_offer, shared_raw);
                }

                let mut direct = Vec::new();
                if let Some(ack) = outcome.ack {
                    direct.push(RoomOutbound::Control(FrameBody::Ack(ack)));
                }
                direct
            }
            Admission::Duplicate { .. } => {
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
                            | WireErrorCode::SessionExpired
                    ),
                    policy_rev: Some(self.room.policy_rev),
                }))]
            }
        }
    }

    /// Take a change into the live document that is in the log now.
    fn promote(&mut self, actor_id: ActorId, offer: &OfferMetadata, raw: &[u8], lsn: u64) {
        // Promote live engine from durable state; reload from WAL if promotion fails.
        if self.engine.import(raw).is_err() {
            let _ = self.reload_engine_from_durable();
            return;
        }
        // After such a reload the later ones of several changes are here already.
        if lsn <= self.room.head_lsn {
            return;
        }
        self.room.head_lsn = lsn;
        self.cached_tail.push(WalChangeRow {
            lsn,
            epoch: self.room.epoch,
            op_id: offer.op_id,
            peer: offer.peer,
            actor_id,
            dek_id: self.cipher_key.dek_id,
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

    fn broadcast_committed_pair(&mut self, offer: Arc<OfferMetadata>, raw: Arc<[u8]>) {
        let cap = self.subscriber_queue_cap;
        let max_sub_bytes = self.subscriber_max_bytes;
        let mut total_delta: isize = 0;

        for s in self.subscribers.values_mut() {
            if !s.closed {
                total_delta += s.push_durable(
                    RoomOutbound::CommittedPair {
                        offer: Arc::clone(&offer),
                        raw: Arc::clone(&raw),
                    },
                    cap,
                    max_sub_bytes,
                );
            }
        }
        self.apply_room_bytes_delta(total_delta);

        // Enforce room-wide outbound byte budget: shed presence first, then evict the
        // slowest/heaviest open subscriber cleanly with its true resumable cursor.
        if self.room_queued_bytes > self.room_max_outbound_bytes {
            let mut freed = 0usize;
            for s in self.subscribers.values_mut() {
                if !s.closed {
                    freed = freed.saturating_add(s.shed_presence());
                }
            }
            self.room_queued_bytes = self.room_queued_bytes.saturating_sub(freed);
        }
        while self.room_queued_bytes > self.room_max_outbound_bytes {
            let slowest = self
                .subscribers
                .iter()
                .filter(|(_, s)| !s.closed && s.queued_bytes > 0)
                .max_by_key(|(_, s)| s.queued_bytes)
                .map(|(&id, _)| id);
            let Some(victim_id) = slowest else {
                break;
            };
            if let Some(sub) = self.subscribers.get_mut(&victim_id) {
                let d = sub.force_close(WireErrorCode::RateLimited, None);
                self.apply_room_bytes_delta(d);
            }
        }
    }

    /// Validate an uploaded client checkpoint against foreign client IDs and unwritten clocks.
    /// Fails closed if live access state cannot be read from the store.
    pub fn validate_client_checkpoint_upload(
        &mut self,
        session_id: Uuid,
        uploaded_bytes: &[u8],
    ) -> Result<(), WireErrorCode> {
        self.sync_access_from_store()?;
        self.verify_subscriber_actor_access(session_id)?;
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
    /// a bounded page of missing committed pairs in LSN order. Fails closed on store error
    /// or expired/revoked actor/login session.
    pub fn handle_need(&mut self, session_id: Uuid, need: &NeedPayload) -> Vec<RoomOutbound> {
        if let Err(code) = self.sync_access_from_store() {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: None,
                code,
                retryable: code == WireErrorCode::Unavailable,
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
        if let Err(code) = self.verify_subscriber_actor_access(session_id) {
            return vec![RoomOutbound::Control(FrameBody::Error(ErrorPayload {
                op_id: None,
                code,
                retryable: matches!(
                    code,
                    WireErrorCode::Unavailable | WireErrorCode::SessionExpired
                ),
                policy_rev: Some(self.room.policy_rev),
            }))];
        }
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
        let (mut page, delivered) = self.build_replay_page(need.after_lsn, None);
        if let Some(s) = self.subscribers.get_mut(&session_id) {
            s.last_delivered_lsn = s.last_delivered_lsn.max(delivered);
        }
        if delivered < self.room.head_lsn {
            page.push(RoomOutbound::Control(FrameBody::Need(NeedPayload {
                after_lsn: self.room.head_lsn,
                vector: self.engine.stamp().vector,
                reason: NeedReason::MissingTail,
            })));
        }
        page
    }

    fn build_replay_page(
        &self,
        after_lsn: u64,
        up_to_lsn: Option<u64>,
    ) -> (Vec<RoomOutbound>, u64) {
        let mut out = Vec::new();
        let mut delivered = after_lsn;
        let mut bytes = 0usize;
        for row in &self.cached_tail {
            if row.lsn <= after_lsn {
                continue;
            }
            if let Some(limit) = up_to_lsn {
                if row.lsn > limit {
                    break;
                }
            }
            let row_bytes = row.raw.len().saturating_add(row.intent_json.len());
            if !out.is_empty()
                && (out.len() >= self.replay_page_limit
                    || bytes.saturating_add(row_bytes) > self.replay_page_bytes)
            {
                break;
            }
            out.push(RoomOutbound::CommittedPair {
                offer: Arc::new(wal_row_to_server_offer(
                    row,
                    self.room.codec,
                    self.room.schema,
                )),
                raw: Arc::from(row.raw.as_slice()),
            });
            bytes = bytes.saturating_add(row_bytes);
            delivered = row.lsn;
        }
        (out, delivered)
    }

    /// Relay an ephemeral `PRESENCE` frame using access state cached within the 1 s recheck
    /// window (0 extra DB round trips inside the window, `A4`). Renews web session `idle_until`
    /// (throttled ~60 s) ONLY when the presence frame carries changed user input (`A1`).
    pub fn handle_presence(&mut self, sender_session: Uuid, presence: PresencePayload) {
        let mono_now = self.last_access_recheck_ms;
        self.handle_presence_at(sender_session, presence, mono_now);
    }

    pub fn handle_presence_at(
        &mut self,
        sender_session: Uuid,
        presence: PresencePayload,
        mono_now_ms: u64,
    ) {
        // Refresh room + all subscribers in ONE batched query only if cached state is >= 1 s old.
        if (self.last_access_recheck_ms == 0
            || mono_now_ms.saturating_sub(self.last_access_recheck_ms)
                >= self.access_recheck_interval_ms)
            && self.tick_access_recheck(mono_now_ms).is_err()
        {
            return;
        }
        if self.room.restore_fenced || self.room.trashed || self.room.is_vault {
            return;
        }
        let est_db_now = self
            .last_db_now_ms
            .saturating_add(mono_now_ms.saturating_sub(self.last_db_mono_ms));
        let user_input_changed = {
            let Some(sub) = self.subscribers.get_mut(&sender_session) else {
                return;
            };
            if sub.closed
                || sub.session.revoked
                || (self.last_db_now_ms > 0 && sub.session.is_expired_at(est_db_now))
            {
                return;
            }
            let fp = PresenceInputFingerprint::from_payload(&presence);
            let changed = fp.has_user_input() && sub.last_presence_input.as_ref() != Some(&fp);
            if changed {
                sub.last_presence_input = Some(fp);
            }
            changed
        };
        if user_input_changed {
            self.maybe_touch_web_session(sender_session, mono_now_ms);
        }
        let cap = self.subscriber_queue_cap;
        let max_sub_bytes = self.subscriber_max_bytes;
        let room_pressure = self.room_queued_bytes >= (self.room_max_outbound_bytes * 3) / 4;
        let mut added = 0usize;
        for (&sid, sub) in &mut self.subscribers {
            if sid != sender_session && !sub.closed {
                added = added.saturating_add(sub.push_presence(
                    presence.clone(),
                    cap,
                    max_sub_bytes,
                    room_pressure,
                ));
            }
        }
        self.room_queued_bytes = self.room_queued_bytes.saturating_add(added);
    }

    /// Drain all queued outbound messages for `session_id`, advancing `last_delivered_lsn`
    /// only as committed pairs are actually delivered to the transport.
    pub fn drain_subscriber(&mut self, session_id: Uuid) -> Vec<RoomOutbound> {
        let Some(sub) = self.subscribers.get_mut(&session_id) else {
            return Vec::new();
        };
        let mut drained = Vec::with_capacity(sub.queue.len());
        let mut freed = 0usize;
        while let Some(item) = sub.queue.pop_front() {
            freed = freed.saturating_add(item.approx_bytes());
            if let RoomOutbound::CommittedPair { ref offer, .. } = item {
                if let Some(lsn) = offer.lsn {
                    sub.last_delivered_lsn = sub.last_delivered_lsn.max(lsn);
                }
            }
            drained.push(item);
        }
        sub.queued_bytes = sub.queued_bytes.saturating_sub(freed);
        self.room_queued_bytes = self.room_queued_bytes.saturating_sub(freed);
        drained
    }

    pub fn subscriber(&self, session_id: Uuid) -> Option<&SubscriberState> {
        self.subscribers.get(&session_id)
    }

    /// Stage 1 of full compaction (inside exclusive room section, zero blob I/O):
    /// captures and restore-verifies the full snapshot at the current room head.
    pub fn prepare_full_compaction(&mut self) -> Result<PreparedFullSnapshot, WireErrorCode> {
        let at_lsn = self.room.head_lsn;
        let prev_verified_id = Some(self.active_checkpoint_record.checkpoint_id);
        let prev_rollback_at_lsn = self.active_checkpoint_record.at_lsn;
        prepare_full_compaction_snapshot(
            &self.room,
            self.lease.owner,
            prev_verified_id,
            prev_rollback_at_lsn,
            self.engine.as_mut(),
            at_lsn,
            self.peer_hwm.clone(),
            self.caps,
        )
    }

    /// Stage 3 of full compaction (after blob upload & CAS complete outside the room lock):
    /// promotes room metadata and retains the previous verified checkpoint's full replay range.
    pub fn apply_full_compaction_result(
        &mut self,
        res: &FullCompactionResult,
        prev_rollback_at_lsn: u64,
        pruned: bool,
    ) -> Result<(), WireErrorCode> {
        self.room.prev_checkpoint_id = Some(self.active_checkpoint_record.checkpoint_id);
        self.room.checkpoint_id = Some(res.checkpoint.checkpoint_id);
        self.room.floor_lsn = res.checkpoint.at_lsn;
        self.active_checkpoint_record = res.checkpoint.clone();
        self.recovered_from_fallback = false;
        self.floor_checkpoint = self
            .engine
            .checkpoint(Cut::Full)
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        if pruned && prev_rollback_at_lsn > 0 {
            self.cached_tail.retain(|r| r.lsn > prev_rollback_at_lsn);
        }
        Ok(())
    }

    /// Run verified full compaction at the current room head (preserving active epoch,
    /// any rows appended above `H`, and the previous verified checkpoint's full replay tail).
    pub fn compact_full(
        &mut self,
        rng: &dyn SecureRandom,
        cfg: CompactionConfig,
    ) -> Result<FullCompactionResult, WireErrorCode> {
        let prepared = self.prepare_full_compaction()?;
        let prev_rollback_at_lsn = prepared.prev_rollback_at_lsn;
        let res = publish_prepared_full_snapshot(
            &self.wal,
            &self.blobs,
            &self.cipher_key,
            rng,
            prepared,
            cfg,
        )?;
        self.apply_full_compaction_result(&res, prev_rollback_at_lsn, cfg.prune_covered_hot_rows)?;
        Ok(res)
    }

    /// Execute an explicit shallow history cut: freezes writes, requires exact `head_lsn = H`
    /// and a live lease, advances `epoch` and `writer_fence`, and immediately issues `RESET`
    /// to every connected old-epoch subscriber. Aborts and rebuilds cleanly if publication fails.
    pub fn compact_shallow(
        &mut self,
        rng: &dyn SecureRandom,
        cut_frontier: Vec<u8>,
    ) -> Result<ShallowTransitionResult, WireErrorCode> {
        self.writes_frozen = true;
        let at_lsn = self.room.head_lsn;
        let result = run_shallow_epoch_transition(
            &self.wal,
            &self.blobs,
            &self.cipher_key,
            rng,
            self.caps,
            &self.room,
            self.lease.owner,
            self.engine.as_mut(),
            at_lsn,
            cut_frontier,
            self.peer_hwm.clone(),
        );
        self.writes_frozen = false;

        let res = match result {
            Ok(res) => res,
            Err(err) => {
                let _ = self.reload_engine_from_durable();
                return Err(err);
            }
        };

        self.room.prev_checkpoint_id = Some(res.archived_old_checkpoint.checkpoint_id);
        self.room.checkpoint_id = Some(res.shallow_checkpoint.checkpoint_id);
        self.room.epoch = res.new_epoch;
        self.room.writer_fence = res.new_fence;
        self.lease.writer_fence = res.new_fence;
        self.room.floor_lsn = at_lsn;
        self.active_checkpoint_record = res.shallow_checkpoint.clone();
        self.cached_tail.retain(|r| r.lsn > at_lsn);

        // Reload live engine strictly from durable state on the new shallow checkpoint & epoch.
        self.reload_engine_from_durable()?;

        // Send RESET and close every connected old-epoch session.
        let mut total_delta: isize = 0;
        for sub in self.subscribers.values_mut() {
            if !sub.closed && sub.epoch < res.new_epoch {
                total_delta += sub.force_close(
                    WireErrorCode::StaleEpoch,
                    Some(FrameBody::Reset(res.reset.clone())),
                );
            }
        }
        self.apply_room_bytes_delta(total_delta);
        Ok(res)
    }

    fn reload_engine_from_durable(&mut self) -> Result<(), WireErrorCode> {
        let mut fresh_room = self
            .wal
            .load_room(self.scope)?
            .ok_or(WireErrorCode::Denied)?;
        let (loaded_rec, floor_cp, used_fallback, fresh_engine, tail, peer_hwm) =
            load_and_replay_room_state(
                &self.wal,
                &self.blobs,
                &self.cipher_key,
                self.scope,
                &fresh_room,
                self.caps,
            )?;
        if used_fallback || loaded_rec.at_lsn < fresh_room.floor_lsn {
            fresh_room.floor_lsn = loaded_rec.at_lsn;
            fresh_room.checkpoint_id = Some(loaded_rec.checkpoint_id);
        }
        self.room = fresh_room;
        self.active_checkpoint_record = loaded_rec;
        self.floor_checkpoint = floor_cp;
        self.engine = fresh_engine;
        self.cached_tail = tail;
        self.peer_hwm = peer_hwm;
        self.recovered_from_fallback = used_fallback;
        Ok(())
    }
}

/// Shared strict durable recovery loader used by BOTH `RoomActor::open` AND
/// `RoomActor::reload_engine_from_durable`.
///
/// Guarantees:
/// - Falls back to `prev_checkpoint_id` only if the latest checkpoint blob fails verification.
/// - Never opens an empty room when checkpoints fail.
/// - Requires exact contiguous LSNs (`expected_lsn + 1`), exact `expected_lsn == room.head_lsn`,
///   zero pending dependencies, and rejects any unexpected epoch in the replayed tail.
#[allow(clippy::type_complexity)]
fn load_and_replay_room_state<W: RoomWalStore, B: CheckpointBlobStore>(
    wal: &W,
    blobs: &B,
    cipher_key: &RoomCipherKey,
    scope: RoomScope,
    room: &RoomRow,
    caps: EngineCapabilities,
) -> Result<
    (
        CheckpointRecord,
        Checkpoint,
        bool,
        Box<dyn CollabEngine>,
        Vec<WalChangeRow>,
        BTreeMap<u64, u64>,
    ),
    WireErrorCode,
> {
    let latest_id = room.checkpoint_id.ok_or(WireErrorCode::CorruptCheckpoint)?;
    let latest_rec = wal
        .load_checkpoint(scope, latest_id)?
        .ok_or(WireErrorCode::CorruptCheckpoint)?;
    let prev_rec = match room.prev_checkpoint_id {
        Some(pid) => wal.load_checkpoint(scope, pid)?,
        None => None,
    };

    let (loaded_rec, floor_cp, used_fallback) = load_verified_with_fallback(
        blobs,
        cipher_key,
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
            epoch: loaded_rec.epoch,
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

    let tail = wal.read_tail(scope, loaded_rec.at_lsn, Some(room.head_lsn), cipher_key)?;
    let mut peer_hwm = loaded_rec.peer_hwm.clone();
    let mut expected_lsn = loaded_rec.at_lsn;
    for row in &tail {
        if row.lsn != expected_lsn + 1 {
            return Err(WireErrorCode::CorruptCheckpoint);
        }
        // Reject unexpected epochs in the tail — NEVER silently skip an acknowledged edit!
        if row.epoch != loaded_rec.epoch || row.epoch != room.epoch {
            return Err(WireErrorCode::CorruptCheckpoint);
        }
        expected_lsn = row.lsn;
        let applied = engine
            .import(&row.raw)
            .map_err(|_| WireErrorCode::CorruptCheckpoint)?;
        if applied.pending {
            return Err(WireErrorCode::CorruptCheckpoint);
        }
        let entry = peer_hwm.entry(row.peer.0).or_insert(0);
        *entry = (*entry).max(row.lsn);
    }
    if expected_lsn != room.head_lsn {
        return Err(WireErrorCode::CorruptCheckpoint);
    }

    Ok((loaded_rec, floor_cp, used_fallback, engine, tail, peer_hwm))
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
        peer_counter: None,
    }
}
