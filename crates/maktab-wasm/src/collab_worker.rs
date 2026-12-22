//! Web Worker binary `maktab.collab.v1` frame codec and sanitized host bridge (`S05-02`).
//!
//! Intentionally depends ONLY on `maktab-protocol`, `sha2`, `tracing`, and `uuid` (zero
//! `loro`/`yrs`/`tokio` dependency) so all five single-engine WASM workers remain strictly
//! isolated and within the launcher/worker transfer budgets while sharing byte-identical
//! `maktab.collab.v1` wire framing with native clients and the regional server.
//!
//! Status labels are derived strictly from durable state and outstanding operations:
//! - Never reports `Synced` when pending/acked/rejected operations exist, when a snapshot
//!   is in flight, or when `committed_lsn < server_head_lsn`.
//! - Verifies BOTH `op_id` and `sha256` digest on every `ACK`.
//! - Reports `EpochResetPending` on `RESET` until `mark_recovery_branch_saved()` confirms
//!   the recovery branch is durably stored.

use maktab_protocol::collab::{
    decode_frame, encode_frame, Digest, FrameBody, FrameHeader, HelloPayload, InboundEvent,
    InboundSequencer, NeedPayload, NeedReason, OfferMetadata, OutboundSequencer, PeerId,
    PingPongPayload, StreamDirection, SyncState, SyncStatusLabel, WireErrorCode, WireFrame,
    COLLAB_SUBPROTOCOL, HEARTBEAT_INTERVAL_MS, HEARTBEAT_MAX_MISSES,
};
use maktab_protocol::native::Locale;
use maktab_protocol::{DocumentId, OperationId};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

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
    server_head_lsn: u64,
    state: SyncState,
    pending_ops: BTreeMap<OperationId, Digest>,
    acked_ops: BTreeSet<OperationId>,
    in_flight_deliveries: BTreeMap<u64, (OperationId, Digest)>,
    rejected_ops: BTreeSet<OperationId>,
    storage_persisted: bool,
    session_expired: bool,
    pending_snapshot: bool,
    recovery_branch_saved: bool,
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
            server_head_lsn: committed_lsn,
            state: SyncState::Offline,
            pending_ops: BTreeMap::new(),
            acked_ops: BTreeSet::new(),
            in_flight_deliveries: BTreeMap::new(),
            rejected_ops: BTreeSet::new(),
            storage_persisted: true,
            session_expired: false,
            pending_snapshot: false,
            recovery_branch_saved: false,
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

    /// Record whether browser storage is durably persisted (`navigator.storage.persisted()`
    /// with OPFS). When `false` (e.g., private/ephemeral windows), local-only edits report
    /// `SavedInSessionOnly` instead of plain `SavedOnDevice`.
    pub fn set_storage_persisted(&mut self, persisted: bool) {
        self.storage_persisted = persisted;
    }

    /// Confirm that the host durably persisted a previously delivered update at `lsn`.
    /// Only after this confirmation does the bridge advance `committed_lsn`, prune matching
    /// `pending_ops`/`acked_ops`, and transition to `Synced` when caught up.
    pub fn confirm_update_persisted(
        &mut self,
        lsn: u64,
    ) -> Result<WorkerBridgeNotice, WireErrorCode> {
        if lsn != self.committed_lsn + 1 {
            return Err(WireErrorCode::InvalidFrame);
        }
        let Some((op_id, digest)) = self.in_flight_deliveries.remove(&lsn) else {
            return Err(WireErrorCode::InvalidFrame);
        };
        self.committed_lsn = lsn;
        if self.pending_ops.get(&op_id) == Some(&digest) {
            self.pending_ops.remove(&op_id);
        }
        self.acked_ops.remove(&op_id);
        if !self.pending_snapshot
            && self.in_flight_deliveries.is_empty()
            && self.committed_lsn >= self.server_head_lsn
        {
            self.state = SyncState::Live;
        }
        Ok(self.notice(self.derive_status_label(), None))
    }

    /// Report that the host failed to durably persist a delivered update at `lsn`.
    /// Leaves `committed_lsn` and `pending_ops`/`acked_ops` untouched and emits
    /// `NEED(ResyncRequested)` from the last durably confirmed LSN.
    pub fn report_update_persist_failed(&mut self, lsn: u64) -> Vec<WorkerBridgeOutput> {
        self.in_flight_deliveries.retain(|&k, _| k < lsn);
        self.state = SyncState::CatchingUp;
        let mut out = Vec::new();
        if let Ok(seq) = self.outbound.next_single() {
            if let Ok(need) = encode_frame(
                self.doc_id,
                self.epoch.max(1),
                seq,
                &FrameBody::Need(NeedPayload {
                    after_lsn: self.committed_lsn,
                    vector: Vec::new(),
                    reason: NeedReason::ResyncRequested,
                }),
            ) {
                out.push(WorkerBridgeOutput::SendBinary(need));
            }
        }
        out.push(WorkerBridgeOutput::Notice(self.notice(
            self.derive_status_label(),
            Some(WireErrorCode::Unavailable),
        )));
        out
    }

    /// Record a locally persisted outbox edit so `WELCOME` / `ACK` never prematurely
    /// claim `Synced` before the edit is confirmed committed.
    pub fn track_local_pending_op(&mut self, op_id: OperationId, digest: Digest) {
        self.pending_ops.insert(op_id, digest);
    }

    /// Clear rejected operations after the user has reviewed them.
    pub fn clear_rejected_ops(&mut self) -> WorkerBridgeNotice {
        self.rejected_ops.clear();
        self.notice(self.derive_status_label(), None)
    }

    /// Mark that the recovery branch for an epoch `RESET` has been durably saved.
    pub fn mark_recovery_branch_saved(&mut self) -> WorkerBridgeNotice {
        self.recovery_branch_saved = true;
        self.notice(self.derive_status_label(), None)
    }

    /// Mark that a fetched verified snapshot has been installed at `at_lsn`.
    pub fn mark_snapshot_installed(&mut self, at_lsn: u64) -> WorkerBridgeNotice {
        self.pending_snapshot = false;
        self.committed_lsn = self.committed_lsn.max(at_lsn);
        if self.committed_lsn >= self.server_head_lsn {
            self.state = SyncState::Live;
        }
        self.notice(self.derive_status_label(), None)
    }

    /// Truthful status label derived strictly from current durable + wire state.
    pub fn derive_status_label(&self) -> SyncStatusLabel {
        if self.state == SyncState::Revoked {
            return SyncStatusLabel::AccessRevoked;
        }
        if self.session_expired {
            return SyncStatusLabel::SessionExpired;
        }
        if self.state == SyncState::Recovering {
            return if self.recovery_branch_saved {
                SyncStatusLabel::RecoveryBranchReady
            } else {
                SyncStatusLabel::EpochResetPending
            };
        }
        if !self.rejected_ops.is_empty() {
            return SyncStatusLabel::EditRejected;
        }
        let local_label = if self.storage_persisted {
            SyncStatusLabel::SavedOnDevice
        } else {
            SyncStatusLabel::SavedInSessionOnly
        };
        if !self.pending_ops.is_empty()
            || !self.acked_ops.is_empty()
            || !self.in_flight_deliveries.is_empty()
        {
            return local_label;
        }
        if self.pending_snapshot
            || self.state == SyncState::CatchingUp
            || self.committed_lsn < self.server_head_lsn
        {
            return SyncStatusLabel::CatchingUp;
        }
        if self.state == SyncState::Live {
            return SyncStatusLabel::Synced;
        }
        local_label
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
        self.in_flight_deliveries.clear();
        self.session_expired = false;
        self.pending_snapshot = false;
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

    /// Encode a non-interleaved `(OFFER, UPDATE)` binary frame pair for a local edit and
    /// register its `(op_id, sha256)` for strict ACK & echo verification.
    pub fn encode_offer_pair(
        &mut self,
        offer: OfferMetadata,
        raw: Vec<u8>,
    ) -> Result<(Vec<u8>, Vec<u8>), WireErrorCode> {
        if offer.peer != self.peer || !offer.is_valid_client_offer() {
            return Err(WireErrorCode::ForeignClientId);
        }
        let op_id = offer.op_id;
        let digest = offer.sha256;
        let (o_seq, u_seq) = self
            .outbound
            .next_pair()
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let offer_bytes = encode_frame(self.doc_id, self.epoch, o_seq, &FrameBody::Offer(offer))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        let update_bytes = encode_frame(self.doc_id, self.epoch, u_seq, &FrameBody::Update(raw))
            .map_err(|_| WireErrorCode::BudgetExceeded)?;
        self.pending_ops.insert(op_id, digest);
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
                self.server_head_lsn = self.server_head_lsn.max(lsn);
                let expected_cursor = self
                    .in_flight_deliveries
                    .keys()
                    .next_back()
                    .copied()
                    .unwrap_or(self.committed_lsn);
                if lsn <= expected_cursor {
                    return Vec::new();
                }
                if lsn != expected_cursor + 1 {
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
                // Do NOT advance `committed_lsn`, drop pending ops, or emit `Synced` until
                // the host explicitly confirms durable storage via `confirm_update_persisted(lsn)`.
                self.in_flight_deliveries
                    .insert(lsn, (pair.offer.op_id, pair.offer.sha256));
                let label = self.derive_status_label();
                vec![
                    WorkerBridgeOutput::DeliverUpdate {
                        offer: pair.offer,
                        raw: pair.raw,
                    },
                    WorkerBridgeOutput::Notice(self.notice(label, None)),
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
                self.server_head_lsn = w.head_lsn;
                self.heartbeat_ms = u64::from(w.heartbeat_ms);
                self.state = if self.committed_lsn < w.head_lsn {
                    SyncState::CatchingUp
                } else {
                    SyncState::Live
                };
                let label = self.derive_status_label();
                vec![WorkerBridgeOutput::Notice(self.notice(label, None))]
            }
            FrameBody::Ack(ack) => {
                // Verify BOTH `op_id` and `sha256` digest! Never emit `Synced` on an
                // unknown/mismatched ACK or while the committed echo is still pending.
                let expected = self.pending_ops.get(&ack.op_id).copied();
                if expected != Some(ack.sha256) {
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
                self.pending_ops.remove(&ack.op_id);
                self.acked_ops.insert(ack.op_id);
                self.server_head_lsn = self.server_head_lsn.max(ack.lsn);
                let label = self.derive_status_label();
                vec![WorkerBridgeOutput::Notice(self.notice(label, None))]
            }
            FrameBody::Snapshot(snap) => {
                self.pending_snapshot = true;
                self.server_head_lsn = self.server_head_lsn.max(snap.at_lsn);
                self.state = SyncState::CatchingUp;
                vec![WorkerBridgeOutput::RequestSnapshot {
                    checkpoint_id: snap.checkpoint_id,
                    at_lsn: snap.at_lsn,
                }]
            }
            FrameBody::Reset(reset) => {
                self.epoch = reset.current_epoch;
                self.pending_snapshot = true;
                self.recovery_branch_saved = false;
                self.state = SyncState::Recovering;
                // Do NOT say `RecoveryBranchReady` before the branch is actually saved!
                vec![
                    WorkerBridgeOutput::Notice(self.notice(
                        SyncStatusLabel::EpochResetPending,
                        Some(WireErrorCode::StaleEpoch),
                    )),
                    WorkerBridgeOutput::RequestSnapshot {
                        checkpoint_id: reset.checkpoint_id,
                        at_lsn: reset.floor_lsn,
                    },
                ]
            }
            FrameBody::Error(err) => {
                if err.code == WireErrorCode::SessionExpired {
                    self.session_expired = true;
                    self.state = SyncState::Offline;
                    self.inbound.reset_on_disconnect();
                    self.in_flight_deliveries.clear();
                    return vec![
                        WorkerBridgeOutput::Notice(
                            self.notice(SyncStatusLabel::SessionExpired, Some(err.code)),
                        ),
                        WorkerBridgeOutput::CloseSocket { retryable: true },
                    ];
                }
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
                if matches!(
                    err.code,
                    WireErrorCode::Denied | WireErrorCode::Protected | WireErrorCode::StaleEpoch
                ) {
                    if let Some(op_id) = err.op_id {
                        self.pending_ops.remove(&op_id);
                        self.acked_ops.remove(&op_id);
                        self.rejected_ops.insert(op_id);
                    }
                    return vec![WorkerBridgeOutput::Notice(
                        self.notice(SyncStatusLabel::EditRejected, Some(err.code)),
                    )];
                }
                let label = self.derive_status_label();
                vec![WorkerBridgeOutput::Notice(
                    self.notice(label, Some(err.code)),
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
        decode_frame_header, AckPayload, Codec, ErrorPayload, ResetPayload, ResetReason, Stamp,
        WelcomePayload, WireLimits, COLLAB_SCHEMA_VERSION,
    };
    use uuid::Uuid;

    #[test]
    fn wasm_worker_codec_agrees_with_golden_header_and_truthful_status_labels() {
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
        // Track a pending offline edit BEFORE connecting: immediate WELCOME must NOT show Synced!
        let op1 = OperationId(Uuid::from_u128(0x0101));
        let raw1 = b"encrypted-update-payload".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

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
        assert!(
            matches!(outs.first(), Some(WorkerBridgeOutput::Notice(n)) if n.status_ar == "حُفظ على الجهاز"),
            "WELCOME with pending local edit must stay SavedOnDevice, not Synced"
        );

        // ACK with wrong digest MUST fail closed and never show Synced.
        let bad_ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 1,
                sha256: Digest([0xEE; 32]),
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let bad_outs = bridge.on_binary_message(&bad_ack, 1200);
        assert!(bad_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::CloseSocket { retryable: true })));

        // Reconnect and process valid ACK -> still SavedOnDevice until committed echo arrives!
        let _ = bridge.start_session(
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
            1300,
            false,
        );
        let _ = bridge.on_binary_message(&welcome, 1310);
        let good_ack = encode_frame(
            doc,
            1,
            2,
            &FrameBody::Ack(AckPayload {
                op_id: op1,
                lsn: 1,
                sha256: dig1,
                vector: Vec::new(),
            }),
        )
        .unwrap();
        let ack_outs = bridge.on_binary_message(&good_ack, 1320);
        assert!(
            matches!(ack_outs.first(), Some(WorkerBridgeOutput::Notice(n)) if n.status_en == "Saved on device")
        );

        // Committed echo delivers pair -> NOW truly Synced!
        let mut echo_offer = OfferMetadata::from_parts(
            op1,
            PeerId(9),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            b"{}".to_vec(),
            raw1.len(),
            dig1,
            1,
        )
        .unwrap();
        echo_offer.lsn = Some(1);
        echo_offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(9)));
        let echo_o = encode_frame(doc, 1, 3, &FrameBody::Offer(echo_offer)).unwrap();
        let echo_u = encode_frame(doc, 1, 4, &FrameBody::Update(raw1)).unwrap();
        assert!(bridge.on_binary_message(&echo_o, 1330).is_empty());
        let echo_outs = bridge.on_binary_message(&echo_u, 1331);
        assert!(echo_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })));
        assert_eq!(bridge.committed_lsn(), 0);
        // Host confirms durable journal write -> NOW truly Synced!
        let confirmed = bridge.confirm_update_persisted(1).expect("confirm lsn 1");
        assert_eq!(confirmed.status_ar, "تمت المزامنة");
        assert_eq!(bridge.committed_lsn(), 1);

        // Rejected edit MUST show EditRejected in EN & AR, NEVER Synced.
        let op2 = OperationId(Uuid::from_u128(0x0202));
        bridge.track_local_pending_op(op2, Digest([0x22; 32]));
        let err_frame = encode_frame(
            doc,
            1,
            5,
            &FrameBody::Error(ErrorPayload {
                op_id: Some(op2),
                code: WireErrorCode::Protected,
                retryable: false,
                policy_rev: Some(2),
            }),
        )
        .unwrap();
        let err_outs = bridge.on_binary_message(&err_frame, 1400);
        assert!(matches!(
            err_outs.first(),
            Some(WorkerBridgeOutput::Notice(n))
                if n.status_en == SyncStatusLabel::EditRejected.text(Locale::En)
                    && n.status_ar == SyncStatusLabel::EditRejected.text(Locale::Ar)
        ));

        // RESET MUST show EpochResetPending BEFORE recovery branch is saved, and
        // RecoveryBranchReady ONLY after `mark_recovery_branch_saved()`.
        let reset_frame = encode_frame(
            doc,
            2,
            6,
            &FrameBody::Reset(ResetPayload {
                reason: ResetReason::ShallowCompaction,
                current_epoch: 2,
                checkpoint_id: Uuid::from_u128(0xCC02),
                floor_lsn: 10,
            }),
        )
        .unwrap();
        let reset_outs = bridge.on_binary_message(&reset_frame, 1500);
        assert!(matches!(
            reset_outs.first(),
            Some(WorkerBridgeOutput::Notice(n))
                if n.status_en == SyncStatusLabel::EpochResetPending.text(Locale::En)
                    && n.status_ar == SyncStatusLabel::EpochResetPending.text(Locale::Ar)
        ));
        let saved_notice = bridge.mark_recovery_branch_saved();
        assert_eq!(
            saved_notice.status_en,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::En)
        );
        assert_eq!(
            saved_notice.status_ar,
            SyncStatusLabel::RecoveryBranchReady.text(Locale::Ar)
        );
    }

    #[test]
    fn c6_worker_bridge_waits_for_host_storage_confirmation_before_advancing_cursor_or_synced() {
        let doc = DocumentId(Uuid::from_u128(0xC601));
        let mut bridge = CollabWorkerBridge::new(doc, PeerId(12), 1, 0);
        let op1 = OperationId(Uuid::from_u128(0xC602));
        let raw1 = b"c6-update-bytes".to_vec();
        let dig1 = Digest(sha256_array(&raw1));
        bridge.track_local_pending_op(op1, dig1);

        let _ = bridge
            .start_session(
                HelloPayload {
                    codec: Codec::LoroV1,
                    schema: COLLAB_SCHEMA_VERSION,
                    peer: PeerId(12),
                    vector: Vec::new(),
                    frontier: Vec::new(),
                    last_lsn: 0,
                    generation: 1,
                    capabilities: 1,
                },
                1_000,
                false,
            )
            .unwrap();
        let welcome = encode_frame(
            doc,
            1,
            1,
            &FrameBody::Welcome(WelcomePayload {
                session: Uuid::from_u128(0xC603),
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
        let _ = bridge.on_binary_message(&welcome, 1_010);

        let mut offer = OfferMetadata::from_parts(
            op1,
            PeerId(12),
            Stamp {
                codec: Codec::LoroV1,
                schema: COLLAB_SCHEMA_VERSION,
                epoch: 1,
                vector: Vec::new(),
                frontier: Vec::new(),
            },
            b"{}".to_vec(),
            raw1.len(),
            dig1,
            1,
        )
        .unwrap();
        offer.lsn = Some(1);
        offer.actor = Some(maktab_protocol::ActorId(Uuid::from_u128(12)));
        let f_offer = encode_frame(doc, 1, 2, &FrameBody::Offer(offer.clone())).unwrap();
        let f_update = encode_frame(doc, 1, 3, &FrameBody::Update(raw1.clone())).unwrap();

        assert!(bridge.on_binary_message(&f_offer, 1_020).is_empty());
        let outs = bridge.on_binary_message(&f_update, 1_021);
        assert!(
            outs.iter()
                .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })),
            "bridge must hand update to host for durable storage"
        );
        assert_eq!(
            bridge.committed_lsn(),
            0,
            "C6: committed_lsn MUST NOT advance before host confirms durable storage"
        );
        assert!(
            !outs.iter().any(|o| matches!(
                o,
                WorkerBridgeOutput::Notice(n) if n.status_en == SyncStatusLabel::Synced.text(Locale::En)
            )),
            "C6: bridge MUST NOT emit Synced before host confirms durable storage"
        );
        assert_ne!(
            bridge.derive_status_label(),
            SyncStatusLabel::Synced,
            "C6: derive_status_label must NOT report Synced before host confirms persistence"
        );

        // If host persistence fails, cursor stays 0 and bridge emits NEED(ResyncRequested).
        let fail_outs = bridge.report_update_persist_failed(1);
        assert_eq!(bridge.committed_lsn(), 0);
        assert!(fail_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::SendBinary(_))));

        // Re-deliver with next monotonic server sequence numbers and confirm durability ->
        // NOW cursor advances to 1 and status becomes Synced.
        let f_offer_retry = encode_frame(doc, 1, 4, &FrameBody::Offer(offer)).unwrap();
        let f_update_retry = encode_frame(doc, 1, 5, &FrameBody::Update(raw1)).unwrap();
        assert!(bridge.on_binary_message(&f_offer_retry, 1_030).is_empty());
        let retry_outs = bridge.on_binary_message(&f_update_retry, 1_031);
        assert!(retry_outs
            .iter()
            .any(|o| matches!(o, WorkerBridgeOutput::DeliverUpdate { .. })));
        let synced = bridge
            .confirm_update_persisted(1)
            .expect("host persistence confirmation succeeds");
        assert_eq!(bridge.committed_lsn(), 1);
        assert_eq!(synced.status_en, SyncStatusLabel::Synced.text(Locale::En));
        assert_eq!(synced.status_ar, SyncStatusLabel::Synced.text(Locale::Ar));

        // Unpersisted / private browser session MUST NOT claim plain SavedOnDevice!
        bridge.set_storage_persisted(false);
        bridge.track_local_pending_op(OperationId(Uuid::from_u128(0xC604)), Digest([0x66; 32]));
        assert_eq!(
            bridge.derive_status_label(),
            SyncStatusLabel::SavedInSessionOnly
        );
        assert_ne!(
            bridge.derive_status_label().text(Locale::En),
            SyncStatusLabel::SavedOnDevice.text(Locale::En)
        );
        assert_ne!(
            bridge.derive_status_label().text(Locale::Ar),
            SyncStatusLabel::SavedOnDevice.text(Locale::Ar)
        );
    }
}
