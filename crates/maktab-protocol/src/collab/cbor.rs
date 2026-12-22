//! Strict RFC 8949 deterministic CBOR primitives shared by all `maktab.collab.v1` control frames.
//!
//! Enforces definite lengths, canonical integer widths, unique length-first sorted UTF-8 map keys,
//! bounded nesting (`<= 32`), bounded container counts, and length checks before allocation.

use crate::collab::limits::{
    MAX_CBOR_ARRAY_ITEMS, MAX_CBOR_DEPTH, MAX_CBOR_MAP_ENTRIES, MAX_CONTROL_FRAME_BYTES,
    MAX_UPDATE_FRAME_BYTES,
};
use crate::collab::types::{Codec, CollabError, CorruptInputCode, Digest, PeerId, Stamp};
use crate::{ActorId, OperationId};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use uuid::Uuid;

// Re-export frame header types and constants kept at `collab::cbor` for S05-01 callers.
pub use crate::collab::frame::{decode_frame_header, encode_frame_header, FrameHeader, FrameKind};
pub use crate::collab::limits::{
    COLLAB_FRAME_HEADER_LEN, COLLAB_FRAME_MAGIC, COLLAB_FRAME_VERSION,
};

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
    /// Optional monotonic journaled peer operation counter carried by client offers.
    pub peer_counter: Option<u64>,
}

impl OfferMetadata {
    /// Construct client-to-server OFFER metadata for a `Batch` with its verified raw SHA-256 digest.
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
            peer_counter: None,
        })
    }

    /// Attach the client's durable journaled peer counter to this offer.
    pub const fn with_peer_counter(mut self, counter: u64) -> Self {
        self.peer_counter = Some(counter);
        self
    }

    /// Returns `true` when this OFFER is valid for client-to-server transmission
    /// (clients may never assign `lsn` or `actor`).
    pub const fn is_valid_client_offer(&self) -> bool {
        self.lsn.is_none() && self.actor.is_none() && self.peer.is_valid_writer()
    }

    /// Returns `true` when this OFFER is valid for server-to-client broadcast
    /// (server offers always assign both `lsn` and `actor`).
    pub const fn is_valid_server_offer(&self) -> bool {
        self.lsn.is_some() && self.actor.is_some() && self.peer.is_valid()
    }
}

/// Canonical CBOR value subset used for `maktab.collab.v1` control frames.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CborVal {
    Uint(u64),
    Bool(bool),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<CborVal>),
    Map(Vec<(String, CborVal)>),
}

pub(crate) fn cbor_key_cmp(a: &str, b: &str) -> core::cmp::Ordering {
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

pub(crate) fn encode_val(
    out: &mut Vec<u8>,
    val: &CborVal,
    depth: usize,
) -> Result<(), CollabError> {
    if depth > MAX_CBOR_DEPTH {
        return Err(CollabError::BudgetExceeded);
    }
    match val {
        CborVal::Uint(n) => encode_head(out, 0, *n),
        CborVal::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        CborVal::Bytes(b) => {
            encode_head(out, 2, b.len() as u64);
            out.extend_from_slice(b);
        }
        CborVal::Text(s) => {
            encode_head(out, 3, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        CborVal::Array(items) => {
            if items.len() > MAX_CBOR_ARRAY_ITEMS {
                return Err(CollabError::BudgetExceeded);
            }
            encode_head(out, 4, items.len() as u64);
            for item in items {
                encode_val(out, item, depth + 1)?;
            }
        }
        CborVal::Map(entries) => {
            if entries.len() > MAX_CBOR_MAP_ENTRIES {
                return Err(CollabError::BudgetExceeded);
            }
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

pub(crate) fn encode_map_with_limit(
    entries: Vec<(String, CborVal)>,
    max_bytes: usize,
) -> Result<Vec<u8>, CollabError> {
    let mut out = Vec::new();
    encode_val(&mut out, &CborVal::Map(entries), 0)?;
    if out.len() > max_bytes {
        return Err(CollabError::BudgetExceeded);
    }
    Ok(out)
}

struct CborReader<'a> {
    data: &'a [u8],
    pos: usize,
    max_bytes: usize,
}

impl<'a> CborReader<'a> {
    fn new(data: &'a [u8], max_bytes: usize) -> Self {
        Self {
            data,
            pos: 0,
            max_bytes,
        }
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
        if major == 7 {
            // Only canonical booleans (false = 20, true = 21) are accepted.
            if info == 20 || info == 21 {
                return Ok((7, u64::from(info)));
            }
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            });
        }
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
                if len > self.max_bytes {
                    return Err(CollabError::BudgetExceeded);
                }
                let bytes = self.take(len)?;
                Ok(CborVal::Bytes(bytes.to_vec()))
            }
            3 => {
                let len = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if len > self.max_bytes {
                    return Err(CollabError::BudgetExceeded);
                }
                let raw = self.take(len)?;
                let text = core::str::from_utf8(raw).map_err(|_| CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidCbor,
                })?;
                Ok(CborVal::Text(String::from(text)))
            }
            4 => {
                let count = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if count > MAX_CBOR_ARRAY_ITEMS {
                    return Err(CollabError::BudgetExceeded);
                }
                if count > self.remaining() {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidCbor,
                    });
                }
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(self.read_val(depth + 1)?);
                }
                Ok(CborVal::Array(items))
            }
            5 => {
                let count = usize::try_from(len_or_val).map_err(|_| CollabError::BudgetExceeded)?;
                if count > MAX_CBOR_MAP_ENTRIES {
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
            7 => match len_or_val {
                20 => Ok(CborVal::Bool(false)),
                21 => Ok(CborVal::Bool(true)),
                _ => Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidCbor,
                }),
            },
            _ => Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            }),
        }
    }
}

pub(crate) fn decode_map_with_limit(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<BTreeMap<String, CborVal>, CollabError> {
    if bytes.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::EmptyPayload,
        });
    }
    if bytes.len() > max_bytes {
        return Err(CollabError::BudgetExceeded);
    }
    let mut reader = CborReader::new(bytes, max_bytes);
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
    Ok(entries.into_iter().collect())
}

pub(crate) fn encode_stamp_val(stamp: &Stamp) -> CborVal {
    CborVal::Map(alloc::vec![
        (
            String::from("codec"),
            CborVal::Text(String::from(stamp.codec.as_str()))
        ),
        (
            String::from("schema"),
            CborVal::Uint(u64::from(stamp.schema))
        ),
        (String::from("epoch"), CborVal::Uint(u64::from(stamp.epoch))),
        (String::from("vector"), CborVal::Bytes(stamp.vector.clone())),
        (
            String::from("frontier"),
            CborVal::Bytes(stamp.frontier.clone())
        ),
    ])
}

pub(crate) fn decode_stamp_val(val: CborVal) -> Result<Stamp, CollabError> {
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
    ensure_empty(&map)?;
    Ok(Stamp {
        codec,
        schema,
        epoch,
        vector,
        frontier,
    })
}

pub(crate) fn take_u64(map: &mut BTreeMap<String, CborVal>, key: &str) -> Result<u64, CollabError> {
    match map.remove(key) {
        Some(CborVal::Uint(n)) => Ok(n),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

pub(crate) fn take_opt_u64(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Option<u64>, CollabError> {
    match map.remove(key) {
        Some(CborVal::Uint(n)) => Ok(Some(n)),
        Some(_) => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
        None => Ok(None),
    }
}

pub(crate) fn take_bool(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<bool, CollabError> {
    match map.remove(key) {
        Some(CborVal::Bool(b)) => Ok(b),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

pub(crate) fn take_bytes(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Vec<u8>, CollabError> {
    match map.remove(key) {
        Some(CborVal::Bytes(b)) => Ok(b),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

pub(crate) fn take_opt_bytes(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Option<Vec<u8>>, CollabError> {
    match map.remove(key) {
        Some(CborVal::Bytes(b)) => Ok(Some(b)),
        Some(_) => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
        None => Ok(None),
    }
}

pub(crate) fn take_text(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<String, CollabError> {
    match map.remove(key) {
        Some(CborVal::Text(s)) => Ok(s),
        _ => Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        }),
    }
}

pub(crate) fn take_uuid(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Uuid, CollabError> {
    let raw = take_bytes(map, key)?;
    let arr: [u8; 16] = raw.try_into().map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    Ok(Uuid::from_bytes(arr))
}

pub(crate) fn take_opt_uuid(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Option<Uuid>, CollabError> {
    match take_opt_bytes(map, key)? {
        Some(raw) => {
            let arr: [u8; 16] = raw.try_into().map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            })?;
            Ok(Some(Uuid::from_bytes(arr)))
        }
        None => Ok(None),
    }
}

pub(crate) fn take_digest(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Digest, CollabError> {
    let raw = take_bytes(map, key)?;
    let arr: [u8; 32] = raw.try_into().map_err(|_| CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?;
    Ok(Digest(arr))
}

pub(crate) fn take_opt_digest(
    map: &mut BTreeMap<String, CborVal>,
    key: &str,
) -> Result<Option<Digest>, CollabError> {
    match take_opt_bytes(map, key)? {
        Some(raw) => {
            let arr: [u8; 32] = raw.try_into().map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidCbor,
            })?;
            Ok(Some(Digest(arr)))
        }
        None => Ok(None),
    }
}

pub(crate) fn ensure_empty(map: &BTreeMap<String, CborVal>) -> Result<(), CollabError> {
    if map.is_empty() {
        Ok(())
    } else {
        Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        })
    }
}

/// Encode `OfferMetadata` as strict RFC 8949 deterministic CBOR.
pub fn encode_offer_cbor(offer: &OfferMetadata) -> Result<Vec<u8>, CollabError> {
    let mut fields = alloc::vec![
        (
            String::from("op_id"),
            CborVal::Bytes(offer.op_id.0.as_bytes().to_vec())
        ),
        (String::from("peer"), CborVal::Uint(offer.peer.0)),
        (String::from("base"), encode_stamp_val(&offer.base)),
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
    if let Some(counter) = offer.peer_counter {
        fields.push((String::from("counter"), CborVal::Uint(counter)));
    }
    encode_map_with_limit(fields, MAX_CONTROL_FRAME_BYTES)
}

/// D5: Shared validation ensuring an `OfferMetadata` fits within `MAX_CONTROL_FRAME_BYTES`
/// even in its full server-broadcast / replay form (with `actor`, `lsn`, and `peer_counter`
/// populated at worst-case CBOR sizes) AND that its raw update payload fits within
/// `MAX_UPDATE_FRAME_BYTES`.
///
/// Called by BOTH the SDK (before journaling) and server admission (before WAL commit) so
/// an edit can never be journaled or committed if it cannot be sent, broadcast, or replayed.
pub fn validate_offer_server_broadcast_budget(offer: &OfferMetadata) -> Result<usize, CollabError> {
    if offer.bytes as usize > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let mut worst_case = offer.clone();
    worst_case.actor = Some(ActorId(Uuid::from_u128(u128::MAX)));
    worst_case.lsn = Some(u64::MAX);
    worst_case.peer_counter = Some(u64::MAX);
    let encoded = encode_offer_cbor(&worst_case)?;
    Ok(encoded.len())
}

/// Decode and strictly validate a deterministic CBOR `OfferMetadata` payload.
pub fn decode_offer_cbor(bytes: &[u8]) -> Result<OfferMetadata, CollabError> {
    let mut map = decode_map_with_limit(bytes, MAX_CONTROL_FRAME_BYTES)?;
    let op_id = OperationId(take_uuid(&mut map, "op_id")?);
    let peer = PeerId(take_u64(&mut map, "peer")?);
    if !peer.is_valid_writer() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidCbor,
        });
    }
    let base = decode_stamp_val(map.remove("base").ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidCbor,
    })?)?;
    let intent_json = take_bytes(&mut map, "intent")?;
    let raw_bytes =
        u32::try_from(take_u64(&mut map, "bytes")?).map_err(|_| CollabError::BudgetExceeded)?;
    if raw_bytes as usize > MAX_UPDATE_FRAME_BYTES {
        return Err(CollabError::BudgetExceeded);
    }
    let sha256 = take_digest(&mut map, "sha256")?;
    let policy_rev = take_u64(&mut map, "policy_rev")?;
    let lsn = take_opt_u64(&mut map, "lsn")?;
    let actor = take_opt_uuid(&mut map, "actor")?.map(ActorId);
    let peer_counter = take_opt_u64(&mut map, "counter")?;
    ensure_empty(&map)?;
    Ok(OfferMetadata {
        op_id,
        peer,
        base,
        intent_json,
        bytes: raw_bytes,
        sha256,
        lsn,
        actor,
        policy_rev,
        peer_counter,
    })
}
