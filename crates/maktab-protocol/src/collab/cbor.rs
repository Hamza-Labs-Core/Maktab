//! Strict deterministic CBOR (RFC 8949) OFFER metadata and 36-byte `maktab.collab.v1` frame
//! header codecs exposed by S05-01 for S05-02.
//!
//! Enforces definite lengths, unique sorted UTF-8 map keys, bounded nesting (`<= 32`), and
//! explicit big-endian header decoding (zero transmutation).

use crate::collab::types::{Codec, CollabError, CorruptInputCode, Digest, PeerId, Stamp};
use crate::{ActorId, DocumentId, OperationId};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use uuid::Uuid;

/// Exact 2-byte frame magic (`MK` = `0x4d 0x4b`).
pub const COLLAB_FRAME_MAGIC: [u8; 2] = *b"MK";
/// Wire protocol version 1 (`maktab.collab.v1`).
pub const COLLAB_FRAME_VERSION: u8 = 1;
/// Exact fixed binary header size in bytes (2+1+1+2+2+16+4+4+4 = 36).
pub const COLLAB_FRAME_HEADER_LEN: usize = 36;
/// Maximum control (CBOR) payload size: 64 KiB.
pub const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;
/// Maximum raw UPDATE payload size: 1 MiB.
pub const MAX_UPDATE_FRAME_BYTES: usize = 1024 * 1024;
/// Maximum CBOR nesting depth.
pub const MAX_CBOR_DEPTH: usize = 32;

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

/// Encode a 36-byte big-endian `maktab.collab.v1` header.
pub fn encode_frame_header(
    header: FrameHeader,
) -> Result<[u8; COLLAB_FRAME_HEADER_LEN], CollabError> {
    let limit = match header.kind {
        FrameKind::Update => MAX_UPDATE_FRAME_BYTES,
        _ => MAX_CONTROL_FRAME_BYTES,
    };
    if header.payload_len as usize > limit {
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
    let limit = match kind {
        FrameKind::Update => MAX_UPDATE_FRAME_BYTES,
        _ => MAX_CONTROL_FRAME_BYTES,
    };
    if payload_len as usize > limit {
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

/// OFFER metadata carried in CBOR frame `0x03`, immediately followed by raw UPDATE `0x04`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OfferMetadata {
    pub op_id: OperationId,
    pub peer: PeerId,
    pub base: Stamp,
    pub intent_json: Vec<u8>,
    pub bytes: u32,
    pub sha256: Digest,
    pub lsn: Option<u64>,
    pub actor: Option<ActorId>,
    pub policy_rev: u64,
}

impl OfferMetadata {
    /// Construct OFFER metadata for a `Batch` with its verified raw update SHA-256 digest.
    pub fn from_parts(
        op_id: OperationId,
        peer: PeerId,
        base: Stamp,
        intent_json: Vec<u8>,
        raw_len: usize,
        sha256: Digest,
        policy_rev: u64,
    ) -> Result<Self, CollabError> {
        if !peer.is_valid_writer() {
            return Err(CollabError::ReusedPeer { peer });
        }
        if raw_len > MAX_UPDATE_FRAME_BYTES {
            return Err(CollabError::BudgetExceeded);
        }
        Ok(Self {
            op_id,
            peer,
            base,
            intent_json,
            bytes: raw_len as u32,
            sha256,
            lsn: None,
            actor: None,
            policy_rev,
        })
    }
}

/// Canonical CBOR value subset used for `maktab.collab.v1` control frames.
#[derive(Clone, Debug, Eq, PartialEq)]
enum CborVal {
    Uint(u64),
    Bytes(Vec<u8>),
    Text(String),
    Map(Vec<(String, CborVal)>),
}

fn cbor_key_cmp(a: &str, b: &str) -> core::cmp::Ordering {
    // RFC 8949 section 4.2.1 deterministic length-first UTF-8 byte order.
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

fn encode_head(out: &mut Vec<u8>, major: u8, val: u64) {
    let prefix = major << 5;
    if val < 24 {
        out.push(prefix | (val as u8));
    } else if val <= u64::from(u8::MAX) {
        out.push(prefix | 24);
        out.push(val as u8);
    } else if val <= u64::from(u16::MAX) {
        out.push(prefix | 25);
        out.extend_from_slice(&(val as u16).to_be_bytes());
    } else if val <= u64::from(u32::MAX) {
        out.push(prefix | 26);
        out.extend_from_slice(&(val as u32).to_be_bytes());
    } else {
        out.push(prefix | 27);
        out.extend_from_slice(&val.to_be_bytes());
    }
}

fn encode_val(out: &mut Vec<u8>, val: &CborVal, depth: usize) -> Result<(), CollabError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(CollabError::BudgetExceeded);
    }
    match val {
        CborVal::Uint(n) => encode_head(out, 0, *n),
        CborVal::Bytes(b) => {
            encode_head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborVal::Text(s) => {
            encode_head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        CborVal::Map(entries) => {
            let mut sorted: Vec<(&String, &CborVal)> =
                entries.iter().map(|(k, v)| (k, v)).collect();
            sorted.sort_by(|(a, _), (b, _)| cbor_key_cmp(a, b));
            for pair in sorted.windows(2) {
                if pair[0].0 == pair[1].0 {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
            }
            encode_head(out, 5, sorted.len() as u64);
            for (k, v) in sorted {
                encode_head(out, 3, k.len() as u64);
                out.extend_from_slice(k.as_bytes());
                encode_val(out, v, depth + 1)?;
            }
        }
    }
    Ok(())
}

struct CborReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> CborReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], CollabError> {
        let end = self.pos.checked_add(len).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })?;
        if end > self.data.len() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            });
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_head(&mut self) -> Result<(u8, u64), CollabError> {
        let initial = self.take(1)?[0];
        let major = initial >> 5;
        let info = initial & 0x1f;
        let val = match info {
            0..=23 => u64::from(info),
            24 => {
                let v = u64::from(self.take(1)?[0]);
                if v < 24 {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                v
            }
            25 => {
                let b = self.take(2)?;
                let v = u64::from(u16::from_be_bytes([b[0], b[1]]));
                if v <= u64::from(u8::MAX) {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                v
            }
            26 => {
                let b = self.take(4)?;
                let v = u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
                if v <= u64::from(u16::MAX) {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                v
            }
            27 => {
                let b = self.take(8)?;
                let v = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                if v <= u64::from(u32::MAX) {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                v
            }
            // Indefinite lengths (31) and unassigned info bytes (28..=30) are forbidden.
            _ => {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidCbor,
                });
            }
        };
        Ok((major, val))
    }

    fn read_val(&mut self, depth: usize) -> Result<CborVal, CollabError> {
        if depth > MAX_CBOR_DEPTH {
            return Err(CollabError::BudgetExceeded);
        }
        let (major, len_or_val) = self.read_head()?;
        match major {
            0 => Ok(CborVal::Uint(len_or_val)),
            2 => {
                let len = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if len > MAX_CONTROL_FRAME_BYTES {
                    return Err(CollabError::BudgetExceeded);
                }
                let bytes = self.take(len)?;
                Ok(CborVal::Bytes(bytes.to_vec()))
            }
            3 => {
                let len = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if len > MAX_CONTROL_FRAME_BYTES {
                    return Err(CollabError::BudgetExceeded);
                }
                let raw = self.take(len)?;
                let text = core::str::from_utf8(raw).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidCbor,
                })?;
                Ok(CborVal::Text(String::from(text)))
            }
            5 => {
                let count = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if count > 64 {
                    return Err(CollabError::BudgetExceeded);
                }
                // Each map entry needs at least 2 bytes (key + value); never pre-allocate
                // beyond remaining input bytes.
                if count > self.remaining() / 2 {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                let mut entries: Vec<(String, CborVal)> = Vec::with_capacity(count);
                let mut prev_key: Option<String> = None;
                for _ in 0..count {
                    let CborVal::Text(key) = self.read_val(depth + 1)? else {
                        return Err(CollabError::CorruptInput {
                            code: CorruptInputCode::InvalidCbor,
                        });
                    };
                    if let Some(ref prev) = prev_key {
                        if cbor_key_cmp(prev, &key) != core::cmp::Ordering::Less {
                            // Reject duplicate or noncanonical key ordering.
                            return Err(CollabError::CorruptInput {
                                code: CorruptInputCode::InvalidCbor,
                            });
                        }
                    }
                    prev_key = Some(key.clone());
                    let val = self.read_val(depth + 1)?;
                    entries.push((key, val));
                }
                Ok(CborVal::Map(entries))
            }
            _ => Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            }),
        }
    }
}

/// Encode `OfferMetadata` as strict RFC 8949 deterministic CBOR.
pub fn encode_offer_cbor(offer: &OfferMetadata) -> Result<Vec<u8>, CollabError> {
    let base_map = CborVal::Map(alloc::vec![
        (
            String::from("codec"),
            CborVal::Text(String::from(offer.base.codec.as_str()))
        ),
        (
            String::from("schema"),
            CborVal::Uint(u64::from(offer.base.schema))
        ),
        (
            String::from("epoch"),
            CborVal::Uint(u64::from(offer.base.epoch))
        ),
        (
            String::from("vector"),
            CborVal::Bytes(offer.base.vector.clone())
        ),
        (
            String::from("frontier"),
            CborVal::Bytes(offer.base.frontier.clone())
        ),
    ]);
    let mut fields = alloc::vec![
        (
            String::from("op_id"),
            CborVal::Bytes(offer.op_id.0.as_bytes().to_vec())
        ),
        (String::from("peer"), CborVal::Uint(offer.peer.0)),
        (String::from("base"), base_map),
        (
            String::from("intent"),
            CborVal::Bytes(offer.intent_json.clone())
        ),
        (String::from("bytes"), CborVal::Uint(u64::from(offer.bytes))),
        (
            String::from("sha256"),
            CborVal::Bytes(offer.sha256.0.to_vec())
        ),
        (String::from("policy_rev"), CborVal::Uint(offer.policy_rev)),
    ];
    if let Some(lsn) = offer.lsn {
        fields.push((String::from("lsn"), CborVal::Uint(lsn)));
    }
    if let Some(actor) = offer.actor {
        fields.push((
            String::from("actor"),
            CborVal::Bytes(actor.0.as_bytes().to_vec()),
        ));
    }
    let mut out = Vec::new();
    encode_val(&mut out, &CborVal::Map(fields), 0)?;
    if out.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    Ok(out)
}

/// Decode and strictly validate a deterministic CBOR `OfferMetadata` payload.
pub fn decode_offer_cbor(bytes: &[u8]) -> Result<OfferMetadata, CollabError> {
    if bytes.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::EmptyPayload,
        });
    }
    if bytes.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let mut reader = CborReader::new(bytes);
    let CborVal::Map(entries) = reader.read_val(0)? else {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    };
    if reader.pos != bytes.len() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let mut map: BTreeMap<String, CborVal> = entries.into_iter().collect();
    let op_id = OperationId(take_uuid(&mut map, "op_id")?);
    let peer = PeerId(take_u64(&mut map, "peer")?);
    if !peer.is_valid_writer() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let base = decode_stamp(map.remove("base").ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?)?;
    let intent_json = take_bytes(&mut map, "intent")?;
    let raw_bytes =
        u32::try_from(take_u64(&mut map, "bytes")?).map_err(|_| CollabError::BudgetExceeded)?;
    if raw_bytes as usize > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let sha_vec = take_bytes(&mut map, "sha256")?;
    let sha256: [u8; 32] = sha_vec.try_into().map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let policy_rev = take_u64(&mut map, "policy_rev")?;
    let lsn = match map.remove("lsn") {
        Some(CborVal::Uint(n)) => Some(n),
        Some(_) => {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            });
        }
        None => None,
    };
    let actor = match map.remove("actor") {
        Some(CborVal::Bytes(b)) => {
            let arr: [u8; 16] = b.try_into().map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            })?;
            Some(ActorId(Uuid::from_bytes(arr)))
        }
        Some(_) => {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            });
        }
        None => None,
    };
    // Reject unknown keys in strict control frames.
    if !map.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    Ok(OfferMetadata {
        op_id,
        peer,
        base,
        intent_json,
        bytes: raw_bytes,
        sha256: Digest(sha256),
        lsn,
        actor,
        policy_rev,
    })
}

fn decode_stamp(val: CborVal) -> Result<Stamp, CollabError> {
    let CborVal::Map(entries) = val else {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    };
    let mut map: BTreeMap<String, CborVal> = entries.into_iter().collect();
    let codec_str = take_text(&mut map, "codec")?;
    let codec = Codec::from_code(&codec_str).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    let schema =
        u16::try_from(take_u64(&mut map, "schema")?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })?;
    let epoch =
        u32::try_from(take_u64(&mut map, "epoch")?).map_err(|_| CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })?;
    let vector = take_bytes(&mut map, "vector")?;
    let frontier = take_bytes(&mut map, "frontier")?;
    if !map.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    Ok(Stamp {
        codec,
        schema,
        epoch,
        vector,
        frontier,
    })
}

fn take_u64(map: &mut BTreeMap<String, CborVal>, key: &str) -> Result<u64, CollabError> {
    match map.remove(key) {
        Some(CborVal::Uint(n)) => Ok(n),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

fn take_bytes(map: &mut BTreeMap<String, CborVal>, key: &str) -> Result<Vec<u8>, CollabError> {
    match map.remove(key) {
        Some(CborVal::Bytes(b)) => Ok(b),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

fn take_text(map: &mut BTreeMap<String, CborVal>, key: &str) -> Result<String, CollabError> {
    match map.remove(key) {
        Some(CborVal::Text(s)) => Ok(s),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

fn take_uuid(map: &mut BTreeMap<String, CborVal>, key: &str) -> Result<Uuid, CollabError> {
    let raw = take_bytes(map, key)?;
    let arr: [u8; 16] = raw.try_into().map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    Ok(Uuid::from_bytes(arr))
}
