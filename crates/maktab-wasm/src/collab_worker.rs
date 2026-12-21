//! Web Worker binary `maktab.collab.v1` frame codec and sanitized host bridge (`S05-02`).
//!
//! Intentionally depends ONLY on `maktab-protocol`, `sha2`, `tracing`, and `uuid` (zero
//! `loro`/`yrs`/`tokio` dependency) so all five single-engine WASM workers remain strictly
//! isolated and within the launcher/worker transfer budgets while sharing byte-identical
//! `maktab.collab.v1` wire framing with native clients and the regional server.

use maktab_protocol::collab::{
    decode_frame, encode_frame, FrameBody, FrameHeader, HelloPayload, InboundEvent,
    InboundSequencer, NeedPayload, NeedReason, OfferMetadata, OutboundSequencer, PeerId,
    PingPongPayload, StreamDirection, SyncState, SyncStatusLabel, WireErrorCode, WireFrame,
    COLLAB_SUBPROTOCOL, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES,
};
use maktab_protocol::native::Locale;
use maktab_protocol::DocumentId;
use sha2::{Digest as _, Sha256};

/// Sanitized host-bridge notification emitted by [`CollabWorkerBridge`] to the UI shell.
/// Never carries raw document text, credentials, URLs, or local filenames.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerBridgeNotice {
    pub state: SyncState,
    pub status_en: &'static str,
    pub status_ar: &'static str,
    pub epoch: u32,
    pub head_lsn: u64,
    pub error_code: Option<WireErrorCode>,
}

/// Outbound frame or lifecycle command returned by [`CollabWorkerBridge`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkerBridgeOutput {
    SendBinary(Vec<u8>),
    DeliverUpdate {
        offer: OfferMetadata,
        raw: Vec<u8>,
    },
    Notice(WorkerBridgeNotice),
    RequestSnapshot {
        checkpoint_id: uuid::Uuid,
        at_lsn: u64,
    },
    CloseSocket {
        retryable: bool,
    },
}

/// Single-threaded WASM Web Worker bridge for binary `maktab.collab.v1` framing.
pub struct CollabWorkerBridge {
    doc_id: DocumentId,
    peer: PeerId,
    epoch: u32,
    committed_lsn: u64,
    state: SyncState,
    inbound: InboundSequencer,
    outbound: OutboundSequencer,
    heartbeat_ms: u64,
    last_activity_ms: u64,
    pending_ping_nonce: Option<u64>,
    missed_heartbeats: u8,
    next_ping_nonce: u64,
}

impl CollabWorkerBridge {
    pub const SUBPROTOCOL: &'static str = COLLAB_SUBPROTOCOL;

    pub fn new(doc_id: DocumentId, peer: PeerId, epoch: u32, committed_lsn: u64) -> Self {
        Self {
            doc_id,
            peer,
            epoch,
            committed_lsn,
            state: SyncState::Offline,
            inbound: InboundSequencer::new(StreamDirection::ServerToClient),
            outbound: OutboundSequencer::new(),
            heartbeat_ms: u64::from(HEARTBEAT_INTERVAL_MS),
            last_activity_ms: 0,
            pending_ping_nonce: None,
            missed_heartbeats: 0,
            next_ping_nonce: 1,
        }
    }

    pub fn state(&self) -> SyncState {
        self.state
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn committed_lsn(&self) -> u64 {
        self.committed_lsn
    }

    /// Encode a `HELLO` frame starting a new `maktab.collab.v1` connection.
    pub fn start_session(
        &mut self,
        hello: HelloPayload,
        now_ms: u64,
        discovery_zero_epoch: bool,
    ) -> Result<Vec<u8>, WireErrorCode> {
        self.inbound = InboundSequencer::new(StreamDirection::ServerToClient);
        self.outbound = OutboundSequencer::new();
        self.last_activity_ms = now_ms;
        self.pending_ping_nonce = None;
        self.missed_heartbeats = 0;
        self.state = SyncState::Negotiating;
        let seq = self
            .outbound
            .next_single()
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let wire_epoch = if discovery_zero_epoch { 0 } else { self.epoch };
        let frame = encode_frame(self.doc_id, wire_epoch, seq, &FrameBody::Hello(hello))
            .map_err(|_| WireErrorCode::InvalidFrame)?;
        tracing::info!(
            name: "ws.negotiate",
            epoch = u64::from(wire_epoch),
            lsn = self.committed_lsn,
            byte_count = frame.len() as u64,
            outcome = "imported",
            reason = "none",
        );
        Ok(frame)
    }

    /// Encode a non-interleaved `(OFFER, UPDATE)` binary frame pair for a local edit.
    pub fn encode_offer_pair(
        &mut self,
        offer: OfferMetadata,
        raw: Vec<u8>,
    ) -> Result<(Vec<u8>, Vec<u8>), WireErrorCode> {
        if offer.peer != self.peer || !offer.is_valid_client_offer() {
            return Err(WireErrorCode::ForeignClientId);
        }
        let (o_seq, u_seq) = self
            .outbound
            .next_pair()
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let offer_bytes = encode_frame(self.doc_id, self.epoch, o_seq, &FrameBody::Offer(offer))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let update_bytes = encode_frame(self.doc_id, self.epoch, u_seq, &FrameBody::Update(raw))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        Ok((offer_bytes, update_bytes))
    }

    /// Process one raw binary WebSocket message from the home-region server.
    pub fn on_binary_message(&mut self, bytes: &[u8], now_ms: u64) -> Vec<WorkerBridgeOutput> {
        self.last_activity_ms = now_ms;
        let frame: WireFrame = match decode_frame(bytes, Some(self.doc_id)) {
            Ok(f) => f,
            Err(_) => {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::CorruptLocalJournal,
                        Some(WireErrorCode::InvalidFrame),
                    )),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        };

        let event = match self.inbound.accept(frame, sha256_array) {
            Ok(ev) => ev,
            Err(_) => {
                self.inbound.reset_on_disconnect();
                self.state = SyncState::Offline;
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::CorruptLocalJournal,
                        Some(WireErrorCode::InvalidFrame),
                    )),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        };

        match event {
            InboundEvent::OfferReserved { .. } => Vec::new(),
            InboundEvent::PairReady(pair) => {
                let Some(lsn) = pair.offer.lsn else {
                    return vec![WorkerBridgeOutput::CloseSocket { retryable: true }];
                };
                if lsn <= self.committed_lsn {
                    return Vec::new();
                }
                if lsn != self.committed_lsn + 1 {
                    if let Ok(seq) = self.outbound.next_single() {
                        if let Ok(need) = encode_frame(
                            self.doc_id,
                            self.epoch.max(1),
                            seq,
                            &FrameBody::Need(NeedPayload {
                                after_lsn: self.committed_lsn,
                                vector: Vec::new(),
                                reason: NeedReason::MissingTail,
                            }),
                        ) {
                            return vec![WorkerBridgeOutput::SendBinary(need)];
                        }
                    }
                    return vec![WorkerBridgeOutput::CloseSocket { retryable: true }];
                }
                self.committed_lsn = lsn;
                self.state = SyncState::Live;
                vec![
                    WorkerBridgeOutput::DeliverUpdate {
                        offer: pair.offer,
                        raw: pair.raw,
                    },
                    WorkerBridgeOutput::Notice(self.notice(SyncStatusLabel::Synced, None)),
                ]
            }
            InboundEvent::Control(ctrl) => self.handle_control(ctrl.header, ctrl.body),
        }
    }

    /// Advance heartbeat timer; sends `PING` every 10 s and closes after 3 missed `PONG`s.
    pub fn on_timer(&mut self, now_ms: u64) -> Vec<WorkerBridgeOutput> {
        if matches!(
            self.state,
            SyncState::Offline | SyncState::Revoked | SyncState::Recovering
        ) {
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
                return vec![
                    WorkerBridgeOutput::Notice(self.notice(SyncStatusLabel::Reconnecting, None)),
                    WorkerBridgeOutput::CloseSocket { retryable: true },
                ];
            }
        }
        let nonce = self.next_ping_nonce;
        self.next_ping_nonce = self.next_ping_nonce.saturating_add(1);
        self.pending_ping_nonce = Some(nonce);
        match self.outbound.next_single().and_then(|seq| {
            encode_frame(
                self.doc_id,
                self.epoch.max(1),
                seq,
                &FrameBody::Ping(PingPongPayload { nonce }),
            )
        }) {
            Ok(bytes) => vec![WorkerBridgeOutput::SendBinary(bytes)],
            Err(_) => {
                self.state = SyncState::Offline;
                vec![WorkerBridgeOutput::CloseSocket { retryable: true }]
            }
        }
    }

    fn handle_control(&mut self, header: FrameHeader, body: FrameBody) -> Vec<WorkerBridgeOutput> {
        match body {
            FrameBody::Welcome(w) => {
                self.epoch = header.epoch.max(self.epoch);
                self.heartbeat_ms = u64::from(w.heartbeat_ms);
                self.state = if self.committed_lsn < w.head_lsn {
                    SyncState::CatchingUp
                } else {
                    SyncState::Live
                };
                let label = if self.state == SyncState::CatchingUp {
                    SyncStatusLabel::CatchingUp
                } else {
                    SyncStatusLabel::Synced
                };
                vec![WorkerBridgeOutput::Notice(self.notice(label, None))]
            }
            FrameBody::Ack(_) => {
                vec![WorkerBridgeOutput::Notice(
                    self.notice(SyncStatusLabel::Synced, None),
                )]
            }
            FrameBody::Snapshot(snap) => {
                self.state = SyncState::CatchingUp;
                vec![WorkerBridgeOutput::RequestSnapshot {
                    checkpoint_id: snap.checkpoint_id,
                    at_lsn: snap.at_lsn,
                }]
            }
            FrameBody::Reset(reset) => {
                self.epoch = reset.current_epoch;
                self.state = SyncState::Recovering;
                vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::RecoveryBranchReady,
                        Some(WireErrorCode::StaleEpoch),
                    )),
                    WorkerBridgeOutput::RequestSnapshot {
                        checkpoint_id: reset.checkpoint_id,
                        at_lsn: reset.floor_lsn,
                    },
                ]
            }
            FrameBody::Error(err) => {
                if err.code == WireErrorCode::Revoked {
                    self.state = SyncState::Revoked;
                    self.inbound.reset_on_disconnect();
                    return vec![
                        WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::AccessRevoked, Some(err.code)),
                        ),
                        WorkerBridgeOutput::CloseSocket { retryable: false },
                    ];
                }
                vec![WorkerBridgeOutput::Notice(
                    self.notice(SyncStatusLabel::SavedOnDevice, Some(err.code)),
                )]
            }
            FrameBody::Ping(p) => match self.outbound.next_single().and_then(|seq| {
                encode_frame(self.doc_id, self.epoch.max(1), seq, &FrameBody::Pong(p))
            }) {
                Ok(bytes) => vec![WorkerBridgeOutput::SendBinary(bytes)],
                Err(_) => vec![WorkerBridgeOutput::CloseSocket { retryable: true }],
            },
            FrameBody::Pong(p) => {
                if self.pending_ping_nonce == Some(p.nonce) {
                    self.pending_ping_nonce = None;
                    self.missed_heartbeats = 0;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn notice(
        &self,
        label: SyncStatusLabel,
        error_code: Option<WireErrorCode>,
    ) -> WorkerBridgeNotice {
        WorkerBridgeNotice {
            state: self.state,
            status_en: label.text(Locale::En),
            status_ar: label.text(Locale::Ar),
            epoch: self.epoch,
            head_lsn: self.committed_lsn,
            error_code,
        }
    }
}

fn sha256_array(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::collab::{
        decode_frame_header, Codec, WelcomePayload, WireLimits, COLLAB_SCHEMA_VERSION,
    };
    use uuid::Uuid;

    #[test]
    fn wasm_worker_codec_agrees_with_golden_header_and_handles_lifecycle() {
        let doc = DocumentId(Uuid::from_u128(1));
        let golden: [u8; 36] = [
            0x4d, 0x4b, 0x01, 0x04, 0x00, 0x00, 0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02,
            0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x04,
        ];
        let hdr = decode_frame_header(&golden).expect("decode golden header in maktab-wasm");
        assert_eq!(hdr.doc_id, doc);
        assert_eq!(hdr.epoch, 2);
        assert_eq!(hdr.seq, 3);
        assert_eq!(hdr.payload_len, 4);

        let mut bridge = CollabWorkerBridge::new(doc, PeerId(9), 1, 0);
        let hello_bytes = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(9),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1000,
                true,
            )
            .expect("hello");
        assert_eq!(bridge.state(), SyncState::Negotiating);
        assert!(!hello_bytes.is_empty());

        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(77),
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
        let outs = bridge.on_binary_message(&welcome, 1100);
        assert_eq!(bridge.state(), SyncState::Live);
        assert!(
            matches!(outs.first(), Some(WorkerBridgeOutput::Notice(n)) if n.status_ar == "تمت المزامنة")
        );
    }
}
