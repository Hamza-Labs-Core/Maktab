//! Binary `maktab.collab.v1` WebSocket session framing, upgrade checks, periodic idle
//! access-cutoff hook, and heartbeat state machine (`S05-02`).
//!
//! Runtime-independent (no `tokio`/`axum` dependency inside `maktab-server`), so it
//! compiles natively and for `wasm32-unknown-unknown` and drives both integration tests
//! and production TLS WebSocket adapters.

use crate::collab::admission::{
    authorize_session_for_room_at, AuthSessionRef, AuthenticatedSession, RoomPolicyGuard,
};
use crate::collab::checkpoint::CheckpointBlobStore;
use crate::collab::crypto::sha256_digest;
use crate::collab::room::{RoomActor, RoomOutbound};
use crate::collab::wal::{RoomRow, RoomWalStore};
use maktab_crypto::SecureRandom;
use maktab_protocol::collab::{
    decode_frame, encode_frame, ErrorPayload, FrameBody, InboundEvent, InboundSequencer,
    OutboundSequencer, PingPongPayload, StreamDirection, SyncState, WireErrorCode,
    COLLAB_SUBPROTOCOL, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES,
};
use maktab_protocol::HomeRegion;

/// Authentication mode presented at WebSocket upgrade.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpgradeAuth {
    /// Web browser upgrade: host-only `__Host-` session + verified same-origin `Origin` header.
    WebSession {
        origin: String,
        expected_origin: String,
    },
    /// Native desktop/mobile upgrade: short-lived DPoP-bound credential verified before upgrade.
    NativeDpop { dpop_verified: bool },
}

/// WebSocket HTTP Upgrade metadata checked before entering binary `maktab.collab.v1` framing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WsUpgradeRequest {
    pub tls: bool,
    pub host_region: HomeRegion,
    pub subprotocol: String,
    pub auth: UpgradeAuth,
    pub session: AuthenticatedSession,
}

/// Validate a WebSocket upgrade against S05-02 ingress rules:
/// - TLS required
/// - exact subprotocol `maktab.collab.v1`
/// - workspace home region matches ingress host
/// - web Origin matches expected home origin OR native DPoP proof verified
/// - session authorized for room (not Vault, not trashed, not tile-only, not revoked, not restore-fenced).
pub fn validate_ws_upgrade_at(
    req: &WsUpgradeRequest,
    room: &RoomRow,
    now_ms: Option<u64>,
) -> Result<(), WireErrorCode> {
    if !req.tls {
        return Err(WireErrorCode::Denied);
    }
    if req.subprotocol != COLLAB_SUBPROTOCOL {
        return Err(WireErrorCode::UpgradeRequired);
    }
    if req.host_region != room.scope.region {
        return Err(WireErrorCode::RegionMismatch);
    }
    match (&req.auth, req.session.auth_session) {
        (
            UpgradeAuth::WebSession {
                origin,
                expected_origin,
            },
            AuthSessionRef::WebSession(sid),
        ) => {
            if origin.is_empty() || origin != expected_origin || sid.is_nil() {
                return Err(WireErrorCode::Denied);
            }
        }
        (UpgradeAuth::NativeDpop { dpop_verified }, AuthSessionRef::NativeFamily(fid)) => {
            if !dpop_verified || fid.is_nil() {
                return Err(WireErrorCode::Denied);
            }
        }
        // A3: Missing, mismatched, nil, or test-only login session MUST fail closed at upgrade.
        _ => return Err(WireErrorCode::Denied),
    }
    authorize_session_for_room_at(&req.session, room, false, now_ms)
}

pub fn validate_ws_upgrade(req: &WsUpgradeRequest, room: &RoomRow) -> Result<(), WireErrorCode> {
    validate_ws_upgrade_at(req, room, None)
}

/// One WebSocket wire message (text frames are strictly forbidden in `maktab.collab.v1`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WsMessage {
    Binary(Vec<u8>),
    Text(String),
    Close,
}

/// Per-connection server-side `maktab.collab.v1` binary WebSocket driver.
///
/// Intentionally keeps NO per-connection peer counter: peer counter continuity comes from
/// the client's journaled counter (carried on `OFFER`) and the room's durable `collab_peer_hwm`
/// (advanced only on durable commit), so reconnects, retries, and refused offers never
/// corrupt or drift the counter.
pub struct CollabSocketSession {
    session: AuthenticatedSession,
    state: SyncState,
    epoch: u32,
    inbound: InboundSequencer,
    outbound: OutboundSequencer,
    heartbeat_ms: u64,
    last_activity_ms: u64,
    pending_ping_nonce: Option<u64>,
    missed_heartbeats: u8,
    next_ping_nonce: u64,
}

impl CollabSocketSession {
    pub fn new(session: AuthenticatedSession, now_ms: u64) -> Self {
        Self {
            session,
            state: SyncState::Negotiating,
            epoch: 0,
            inbound: InboundSequencer::new(StreamDirection::ClientToServer),
            outbound: OutboundSequencer::new(),
            heartbeat_ms: u64::from(HEARTBEAT_INTERVAL_MS),
            last_activity_ms: now_ms,
            pending_ping_nonce: None,
            missed_heartbeats: 0,
            next_ping_nonce: 1,
        }
    }

    pub fn state(&self) -> SyncState {
        self.state
    }

    pub fn session(&self) -> &AuthenticatedSession {
        &self.session
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.state, SyncState::Offline | SyncState::Revoked)
    }

    /// Server event-loop tick hook (`S05-02`):
    /// 1. Rechecks authoritative room access/restore-fence/trash state within the bounded
    ///    `ACCESS_RECHECK_INTERVAL_MS` (default 1 s) even when this socket is completely idle.
    /// 2. Flushes any queued revocation/close/broadcast frames immediately and unregisters
    ///    this socket from `room` if it was closed.
    /// 3. Advances the 10-second heartbeat timer (closing & unregistering after 3 missed `PONG`s).
    pub fn on_tick<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard>(
        &mut self,
        now_ms: u64,
        room: &mut RoomActor<W, B, P>,
    ) -> Vec<WsMessage> {
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
            return Vec::new();
        }
        let _ = room.tick_access_recheck(now_ms);
        let mut out = self.flush_room_queue(room);
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
            return out;
        }
        let hb = self.on_timer(now_ms);
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
        }
        out.extend(hb);
        out
    }

    /// Advance the server heartbeat timer; emits `PING` every 10 s and closes the socket
    /// after 3 consecutive missed `PONG` responses.
    pub fn on_timer(&mut self, now_ms: u64) -> Vec<WsMessage> {
        if self.is_closed() {
            return Vec::new();
        }
        if now_ms.saturating_sub(self.last_activity_ms) < self.heartbeat_ms {
            return Vec::new();
        }
        self.last_activity_ms = now_ms;
        if self.pending_ping_nonce.is_some() {
            self.missed_heartbeats = self.missed_heartbeats.saturating_add(1);
            if self.missed_heartbeats >= HEARTBEAT_MAX_MISSES {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![WsMessage::Close];
            }
        }
        let nonce = self.next_ping_nonce;
        self.next_ping_nonce = self.next_ping_nonce.saturating_add(1);
        self.pending_ping_nonce = Some(nonce);
        match self.encode_control(&FrameBody::Ping(PingPongPayload { nonce })) {
            Ok(bytes) => vec![WsMessage::Binary(bytes)],
            Err(_) => {
                self.state = SyncState::Offline;
                vec![WsMessage::Close]
            }
        }
    }

    /// Process one incoming WebSocket message against `room` and return binary frames
    /// (or `WsMessage::Close`) to send back to this connection.
    pub fn on_message<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard>(
        &mut self,
        msg: WsMessage,
        mono_now_ms: u64,
        room: &mut RoomActor<W, B, P>,
        rng: &dyn SecureRandom,
    ) -> Vec<WsMessage> {
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
            return vec![WsMessage::Close];
        }
        // A5: `mono_now_ms` is monotonic (used strictly for heartbeat/recheck/touch intervals);
        // access deadlines are checked against the database Unix clock inside `room`.
        self.last_activity_ms = mono_now_ms;

        let bytes = match msg {
            WsMessage::Binary(b) => b,
            WsMessage::Text(_) => {
                // Text frames are strictly forbidden in `maktab.collab.v1`.
                room.disconnect_subscriber(self.session.session_id);
                return self.fail_and_close(WireErrorCode::InvalidFrame);
            }
            WsMessage::Close => {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                room.disconnect_subscriber(self.session.session_id);
                return vec![WsMessage::Close];
            }
        };

        let frame = match decode_frame(&bytes, Some(self.session.scope.doc_id)) {
            Ok(f) => f,
            Err(_) => {
                room.disconnect_subscriber(self.session.session_id);
                return self.fail_and_close(WireErrorCode::InvalidFrame);
            }
        };

        let event = match self.inbound.accept(frame, |raw| sha256_digest(raw).0) {
            Ok(ev) => ev,
            Err(_) => {
                room.disconnect_subscriber(self.session.session_id);
                return self.fail_and_close(WireErrorCode::InvalidFrame);
            }
        };

        let room_responses = match event {
            InboundEvent::OfferReserved { .. } => return Vec::new(),
            InboundEvent::PairReady(pair) => {
                if self.state != SyncState::Live {
                    room.disconnect_subscriber(self.session.session_id);
                    return self.fail_and_close(WireErrorCode::InvalidFrame);
                }
                let peer_counter = pair.offer.peer_counter.unwrap_or(0);
                room.handle_client_offer_at(
                    self.session.session_id,
                    &pair.offer,
                    &pair.raw,
                    peer_counter,
                    mono_now_ms,
                    rng,
                )
            }
            InboundEvent::Control(ctrl) => match ctrl.body {
                FrameBody::Hello(hello) => {
                    if self.state != SyncState::Negotiating {
                        room.disconnect_subscriber(self.session.session_id);
                        return self.fail_and_close(WireErrorCode::InvalidFrame);
                    }
                    let out = room.handle_hello(self.session.clone(), ctrl.header.epoch, &hello);
                    if out
                        .iter()
                        .any(|m| matches!(m, RoomOutbound::Control(FrameBody::Welcome(_))))
                    {
                        self.epoch = room.room().epoch;
                        self.state = SyncState::Live;
                    }
                    out
                }
                FrameBody::Need(need) => {
                    if self.state != SyncState::Live {
                        room.disconnect_subscriber(self.session.session_id);
                        return self.fail_and_close(WireErrorCode::InvalidFrame);
                    }
                    room.handle_need(self.session.session_id, &need)
                }
                FrameBody::Presence(pres) => {
                    if self.state == SyncState::Live {
                        room.handle_presence_at(self.session.session_id, pres, mono_now_ms);
                    }
                    Vec::new()
                }
                FrameBody::Ping(p) => vec![RoomOutbound::Control(FrameBody::Pong(p))],
                FrameBody::Pong(p) => {
                    if self.pending_ping_nonce == Some(p.nonce) {
                        self.pending_ping_nonce = None;
                        self.missed_heartbeats = 0;
                    }
                    Vec::new()
                }
                // Server-only frames arriving from a client are rejected.
                _ => {
                    room.disconnect_subscriber(self.session.session_id);
                    return self.fail_and_close(WireErrorCode::InvalidFrame);
                }
            },
        };

        let encoded = self.encode_room_outbound(room_responses);
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
        }
        encoded
    }

    /// Drain broadcast / revocation / reset messages queued on `room` for this session.
    /// Unregisters the subscriber from `room` automatically once a `Close` is drained.
    pub fn flush_room_queue<W: RoomWalStore, B: CheckpointBlobStore, P: RoomPolicyGuard>(
        &mut self,
        room: &mut RoomActor<W, B, P>,
    ) -> Vec<WsMessage> {
        let queued = room.drain_subscriber(self.session.session_id);
        let encoded = self.encode_room_outbound(queued);
        if self.is_closed() {
            room.disconnect_subscriber(self.session.session_id);
        }
        encoded
    }

    fn encode_room_outbound(&mut self, items: Vec<RoomOutbound>) -> Vec<WsMessage> {
        let mut out = Vec::new();
        for item in items {
            match item {
                RoomOutbound::Control(body) => {
                    if let FrameBody::Reset(ref r) = body {
                        self.epoch = r.current_epoch;
                    }
                    match self.encode_control(&body) {
                        Ok(b) => out.push(WsMessage::Binary(b)),
                        Err(_) => {
                            self.state = SyncState::Offline;
                            out.push(WsMessage::Close);
                            break;
                        }
                    }
                }
                RoomOutbound::CommittedPair { offer, raw } => {
                    let Ok((o_seq, u_seq)) = self.outbound.next_pair() else {
                        self.state = SyncState::Offline;
                        out.push(WsMessage::Close);
                        break;
                    };
                    let epoch = offer.base.epoch.max(self.epoch).max(1);
                    let Ok(o_bytes) = encode_frame(
                        self.session.scope.doc_id,
                        epoch,
                        o_seq,
                        &FrameBody::Offer((*offer).clone()),
                    ) else {
                        self.state = SyncState::Offline;
                        out.push(WsMessage::Close);
                        break;
                    };
                    let Ok(u_bytes) = encode_frame(
                        self.session.scope.doc_id,
                        epoch,
                        u_seq,
                        &FrameBody::Update(raw.to_vec()),
                    ) else {
                        self.state = SyncState::Offline;
                        out.push(WsMessage::Close);
                        break;
                    };
                    out.push(WsMessage::Binary(o_bytes));
                    out.push(WsMessage::Binary(u_bytes));
                }
                RoomOutbound::Close { code, .. } => {
                    self.inbound.reset_on_disconnect();
                    self.state = if code == WireErrorCode::Revoked {
                        SyncState::Revoked
                    } else {
                        SyncState::Offline
                    };
                    out.push(WsMessage::Close);
                    break;
                }
            }
        }
        out
    }

    fn encode_control(
        &mut self,
        body: &FrameBody,
    ) -> Result<Vec<u8>, maktab_protocol::collab::CollabError> {
        let seq = self.outbound.next_single()?;
        let epoch = self.epoch.max(1);
        encode_frame(self.session.scope.doc_id, epoch, seq, body)
    }

    fn fail_and_close(&mut self, code: WireErrorCode) -> Vec<WsMessage> {
        self.inbound.reset_on_disconnect();
        let mut out = Vec::new();
        if let Ok(bytes) = self.encode_control(&FrameBody::Error(ErrorPayload {
            op_id: None,
            code,
            retryable: false,
            policy_rev: None,
        })) {
            out.push(WsMessage::Binary(bytes));
        }
        self.state = SyncState::Offline;
        out.push(WsMessage::Close);
        out
    }
}
