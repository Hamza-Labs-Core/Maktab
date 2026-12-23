//! Binary 36-byte `maktab.collab.v1` frame header, full frame codec, sync states, admission
//! outcomes, and strict OFFER+UPDATE pair sequencing (`S05-02`).

use crate::collab::cbor::OfferMetadata;
use crate::collab::control::{decode_body, encode_body, FrameBody, WireErrorCode};
use crate::collab::limits::{
    COLLAB_FRAME_HEADER_LEN, COLLAB_FRAME_MAGIC, COLLAB_FRAME_VERSION, MAX_CONTROL_FRAME_BYTES,
    MAX_PRESENCE_FRAME_BYTES, MAX_STREAM_SEQ, MAX_UPDATE_FRAME_BYTES,
};
use crate::collab::types::{CollabError, CorruptInputCode};
use crate::DocumentId;
use alloc::vec::Vec;
use uuid::Uuid;

/// Frame kind identifiers for `maktab.collab.v1`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum FrameKind {
    Hello = 0x01,
    Welcome = 0x02,
    Offer = 0x03,
    Update = 0x04,
    Ack = 0x05,
    Need = 0x06,
    Snapshot = 0x07,
    Reset = 0x08,
    Error = 0x09,
    Presence = 0x0a,
    Ping = 0x0b,
    Pong = 0x0c,
}

impl FrameKind {
    pub const ALL: [Self; 12] = [
        Self::Hello,
        Self::Welcome,
        Self::Offer,
        Self::Update,
        Self::Ack,
        Self::Need,
        Self::Snapshot,
        Self::Reset,
        Self::Error,
        Self::Presence,
        Self::Ping,
        Self::Pong,
    ];

    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Hello),
            0x02 => Some(Self::Welcome),
            0x03 => Some(Self::Offer),
            0x04 => Some(Self::Update),
            0x05 => Some(Self::Ack),
            0x06 => Some(Self::Need),
            0x07 => Some(Self::Snapshot),
            0x08 => Some(Self::Reset),
            0x09 => Some(Self::Error),
            0x0a => Some(Self::Presence),
            0x0b => Some(Self::Ping),
            0x0c => Some(Self::Pong),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::Welcome => "welcome",
            Self::Offer => "offer",
            Self::Update => "update",
            Self::Ack => "ack",
            Self::Need => "need",
            Self::Snapshot => "snapshot",
            Self::Reset => "reset",
            Self::Error => "error",
            Self::Presence => "presence",
            Self::Ping => "ping",
            Self::Pong => "pong",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == code)
    }

    /// Maximum allowed payload size in bytes for this frame kind.
    pub const fn max_payload_bytes(self) -> usize {
        match self {
            Self::Update => MAX_UPDATE_FRAME_BYTES,
            Self::Presence => MAX_PRESENCE_FRAME_BYTES,
            _ => MAX_CONTROL_FRAME_BYTES,
        }
    }
}

/// Decoded 36-byte `maktab.collab.v1` frame header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameHeader {
    pub kind: FrameKind,
    pub doc_id: DocumentId,
    pub epoch: u32,
    pub seq: u32,
    pub payload_len: u32,
}

/// Complete decoded `maktab.collab.v1` binary WebSocket frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WireFrame {
    pub header: FrameHeader,
    pub body: FrameBody,
}

impl FrameBody {
    pub const fn kind(&self) -> FrameKind {
        match self {
            Self::Hello(_) => FrameKind::Hello,
            Self::Welcome(_) => FrameKind::Welcome,
            Self::Offer(_) => FrameKind::Offer,
            Self::Update(_) => FrameKind::Update,
            Self::Ack(_) => FrameKind::Ack,
            Self::Need(_) => FrameKind::Need,
            Self::Snapshot(_) => FrameKind::Snapshot,
            Self::Reset(_) => FrameKind::Reset,
            Self::Error(_) => FrameKind::Error,
            Self::Presence(_) => FrameKind::Presence,
            Self::Ping(_) => FrameKind::Ping,
            Self::Pong(_) => FrameKind::Pong,
        }
    }
}

/// Client and socket synchronization lifecycle states (`S05-02`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SyncState {
    Offline,
    Negotiating,
    CatchingUp,
    Sending,
    Live,
    Recovering,
    Revoked,
}

impl SyncState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Negotiating => "negotiating",
            Self::CatchingUp => "catching_up",
            Self::Sending => "sending",
            Self::Live => "live",
            Self::Recovering => "recovering",
            Self::Revoked => "revoked",
        }
    }
}

/// Room admission outcome for one client OFFER+UPDATE pair (`S05-02`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Commit { lsn: u64 },
    Duplicate { lsn: u64 },
    NeedBase,
    Reject(WireErrorCode),
}

/// Encode a 36-byte big-endian `maktab.collab.v1` header without transmutation.
pub fn encode_frame_header(
    header: FrameHeader,
) -> Result<[u8; COLLAB_FRAME_HEADER_LEN], CollabError> {
    if header.payload_len as usize > header.kind.max_payload_bytes() {
        return Err(CollabError::BudgetExceeded);
    }
    let mut out = [0u8; COLLAB_FRAME_HEADER_LEN];
    out[0..2].copy_from_slice(&COLLAB_FRAME_MAGIC);
    out[2] = COLLAB_FRAME_VERSION;
    out[3] = header.kind as u8;
    out[4..6].copy_from_slice(&0u16.to_be_bytes());
    out[6..8].copy_from_slice(&(COLLAB_FRAME_HEADER_LEN as u16).to_be_bytes());
    out[8..24].copy_from_slice(header.doc_id.0.as_bytes());
    out[24..28].copy_from_slice(&header.epoch.to_be_bytes());
    out[28..32].copy_from_slice(&header.seq.to_be_bytes());
    out[32..36].copy_from_slice(&header.payload_len.to_be_bytes());
    Ok(out)
}

/// Decode and validate a 36-byte big-endian `maktab.collab.v1` header.
///
/// Rejects truncated headers, wrong magic/version, unknown frame kinds, non-zero flags,
/// unexpected header lengths, and payload lengths exceeding kind limits BEFORE allocation.
pub fn decode_frame_header(bytes: &[u8]) -> Result<FrameHeader, CollabError> {
    if bytes.len() < COLLAB_FRAME_HEADER_LEN {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidFrameHeader,
        });
    }
    if bytes[0..2] != COLLAB_FRAME_MAGIC || bytes[2] != COLLAB_FRAME_VERSION {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidFrameHeader,
        });
    }
    let kind = FrameKind::from_byte(bytes[3]).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidFrameHeader,
    })?;
    let flags = u16::from_be_bytes([bytes[4], bytes[5]]);
    let header_len = u16::from_be_bytes([bytes[6], bytes[7]]);
    if flags != 0 || usize::from(header_len) != COLLAB_FRAME_HEADER_LEN {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidFrameHeader,
        });
    }
    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&bytes[8..24]);
    let epoch = u32::from_be_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let seq = u32::from_be_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
    let payload_len = u32::from_be_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]);
    if payload_len as usize > kind.max_payload_bytes() {
        return Err(CollabError::BudgetExceeded);
    }
    Ok(FrameHeader {
        kind,
        doc_id: DocumentId(Uuid::from_bytes(uuid_bytes)),
        epoch,
        seq,
        payload_len,
    })
}

/// Encode a complete `maktab.collab.v1` binary WebSocket frame.
pub fn encode_frame(
    doc_id: DocumentId,
    epoch: u32,
    seq: u32,
    body: &FrameBody,
) -> Result<Vec<u8>, CollabError> {
    let payload = encode_body(body)?;
    let kind = body.kind();
    if payload.len() > kind.max_payload_bytes() {
        return Err(CollabError::BudgetExceeded);
    }
    let header = encode_frame_header(FrameHeader {
        kind,
        doc_id,
        epoch,
        seq,
        payload_len: payload.len() as u32,
    })?;
    let mut out = Vec::with_capacity(COLLAB_FRAME_HEADER_LEN + payload.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decode one complete `maktab.collab.v1` binary WebSocket message.
///
/// Enforces exact frame length (`36 + payload_len`), optional route `expected_doc` match,
/// length caps before allocation, and strict deterministic CBOR for control frames.
pub fn decode_frame(
    bytes: &[u8],
    expected_doc: Option<DocumentId>,
) -> Result<WireFrame, CollabError> {
    let header = decode_frame_header(bytes)?;
    if let Some(doc_id) = expected_doc {
        if header.doc_id != doc_id {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidFrameHeader,
            });
        }
    }
    let expected_total = COLLAB_FRAME_HEADER_LEN
        .checked_add(header.payload_len as usize)
        .ok_or(CollabError::BudgetExceeded)?;
    if bytes.len() != expected_total {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidFrameHeader,
        });
    }
    let payload = &bytes[COLLAB_FRAME_HEADER_LEN..];
    let body = decode_body(header.kind, payload)?;
    Ok(WireFrame { header, body })
}

/// Direction of a `maktab.collab.v1` stream for OFFER+UPDATE validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamDirection {
    ClientToServer,
    ServerToClient,
}

/// Completed, length- and digest-checked OFFER+UPDATE pair.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedOfferPair {
    pub epoch: u32,
    pub offer_seq: u32,
    pub update_seq: u32,
    pub offer: OfferMetadata,
    pub raw: Vec<u8>,
}

/// Outcome of feeding one decoded frame into [`InboundSequencer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InboundEvent {
    /// Non-pair control frame (HELLO, WELCOME, ACK, NEED, SNAPSHOT, RESET, ERROR, PRESENCE, PING, PONG).
    Control(WireFrame),
    /// OFFER accepted; waiting for the immediately following UPDATE at `expected_seq`.
    OfferReserved { expected_seq: u32 },
    /// Matching UPDATE received and verified against the reserved OFFER's byte length and SHA-256.
    PairReady(VerifiedOfferPair),
}

#[derive(Clone, Debug)]
struct PendingOffer {
    epoch: u32,
    offer_seq: u32,
    expected_update_seq: u32,
    offer: OfferMetadata,
}

/// Per-connection, per-direction inbound sequencer enforcing:
/// - strictly monotone `seq: u32` (rejecting zero, replays, gaps after OFFER, and wrap)
/// - OFFER reserving the **very next** sequence for **exactly one** UPDATE without interleaving
/// - direction rules (only server OFFERs may carry `lsn` and `actor`)
/// - pre-decode byte length and SHA-256 verification via caller-supplied hash function
/// - discarding incomplete pairs on disconnect.
#[derive(Clone, Debug)]
pub struct InboundSequencer {
    direction: StreamDirection,
    last_seq: u32,
    pending: Option<PendingOffer>,
}

impl InboundSequencer {
    pub const fn new(direction: StreamDirection) -> Self {
        Self {
            direction,
            last_seq: 0,
            pending: None,
        }
    }

    pub const fn last_seq(&self) -> u32 {
        self.last_seq
    }

    pub const fn has_pending_offer(&self) -> bool {
        self.pending.is_some()
    }

    /// Discard any incomplete OFFER pair on disconnect.
    pub fn reset_on_disconnect(&mut self) {
        self.pending = None;
    }

    /// Validate sequence ordering and OFFER+UPDATE pairing for `frame`.
    /// `sha256_fn` computes the 32-byte SHA-256 digest of raw UPDATE bytes.
    pub fn accept<F>(&mut self, frame: WireFrame, sha256_fn: F) -> Result<InboundEvent, CollabError>
    where
        F: FnOnce(&[u8]) -> [u8; 32],
    {
        let seq = frame.header.seq;
        if seq == 0 || seq <= self.last_seq {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidFrameHeader,
            });
        }

        if let Some(pending) = self.pending.take() {
            // An OFFER reserves the VERY NEXT sequence for EXACTLY ONE UPDATE in this direction.
            if frame.header.kind != FrameKind::Update
                || seq != pending.expected_update_seq
                || frame.header.epoch != pending.epoch
            {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidFrameHeader,
                });
            }
            let FrameBody::Update(raw) = frame.body else {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidFrameHeader,
                });
            };
            if raw.len() != pending.offer.bytes as usize {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
            if sha256_fn(&raw) != pending.offer.sha256.0 {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::DigestMismatch,
                });
            }
            self.last_seq = seq;
            return Ok(InboundEvent::PairReady(VerifiedOfferPair {
                epoch: pending.epoch,
                offer_seq: pending.offer_seq,
                update_seq: seq,
                offer: pending.offer,
                raw,
            }));
        }

        // No pending OFFER: bare UPDATE is illegal.
        match frame.body {
            FrameBody::Update(_) => Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidFrameHeader,
            }),
            FrameBody::Offer(offer) => {
                let dir_ok = match self.direction {
                    StreamDirection::ClientToServer => offer.is_valid_client_offer(),
                    StreamDirection::ServerToClient => offer.is_valid_server_offer(),
                };
                if !dir_ok || frame.header.epoch == 0 {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                let expected_update_seq = seq.checked_add(1).ok_or(CollabError::BudgetExceeded)?;
                self.last_seq = seq;
                self.pending = Some(PendingOffer {
                    epoch: frame.header.epoch,
                    offer_seq: seq,
                    expected_update_seq,
                    offer,
                });
                Ok(InboundEvent::OfferReserved {
                    expected_seq: expected_update_seq,
                })
            }
            _ => {
                // Only HELLO may carry epoch 0 (initial discovery).
                if frame.header.epoch == 0 && frame.header.kind != FrameKind::Hello {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidFrameHeader,
                    });
                }
                self.last_seq = seq;
                Ok(InboundEvent::Control(frame))
            }
        }
    }
}

/// Outbound stream sequence allocator that refuses sequence wrap and allocates consecutive
/// `(offer_seq, update_seq)` pairs atomically.
#[derive(Clone, Copy, Debug)]
pub struct OutboundSequencer {
    next_seq: u32,
}

impl Default for OutboundSequencer {
    fn default() -> Self {
        Self::new()
    }
}

impl OutboundSequencer {
    pub const fn new() -> Self {
        Self { next_seq: 1 }
    }

    /// Allocate one sequence number for a standalone control frame.
    /// Fails closed before wrapping so the caller reconnects cleanly.
    pub fn next_single(&mut self) -> Result<u32, CollabError> {
        if self.next_seq == 0 || self.next_seq > MAX_STREAM_SEQ {
            return Err(CollabError::BudgetExceeded);
        }
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        Ok(seq)
    }

    /// Allocate two consecutive sequence numbers `(offer_seq, update_seq)` without interleaving.
    pub fn next_pair(&mut self) -> Result<(u32, u32), CollabError> {
        if self.next_seq == 0 || self.next_seq >= MAX_STREAM_SEQ {
            return Err(CollabError::BudgetExceeded);
        }
        let offer_seq = self.next_seq;
        let update_seq = offer_seq + 1;
        self.next_seq = update_seq.saturating_add(1);
        Ok((offer_seq, update_seq))
    }
}
