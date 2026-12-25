//! Public document font packs: fixed identifiers, the pinned reference carried by the
//! release manifest, and the opaque raw container that the worker validates.
//!
//! A pack is served as opaque Brotli-9 bytes with no `Content-Encoding`. The shell
//! only ever names a pack by its fixed public identifier. Characters, ranges and
//! document font names never reach the asset host.

use super::frame::{Reader, Writer};
use super::WebErrorCode;
use alloc::string::String;
use alloc::vec::Vec;

/// Schema of both [`PackRef`] and the raw container.
pub const PACK_SCHEMA: u16 = 1;

/// Largest compressed pack accepted from cache or network (8 MiB).
pub const MAX_PACK_COMPRESSED_BYTES: u32 = 8 * 1024 * 1024;

/// Largest decoded pack accepted by a worker (16 MiB).
pub const MAX_PACK_RAW_BYTES: u32 = 16 * 1024 * 1024;

/// Most faces in one pack.
pub const MAX_PACK_FACES: usize = 16;

/// Magic prefix of the raw container.
pub const PACK_MAGIC: [u8; 4] = *b"MKFP";

/// Fixed-width container header: magic, schema, pack, version, face count.
const CONTAINER_HEAD_LEN: usize = 4 + 2 + 1 + 4 + 1;

/// One face record: family, weight, italic, collection index, offset, length, digest.
const FACE_RECORD_LEN: usize = 1 + 2 + 1 + 4 + 4 + 4 + 32;

/// Fixed public pack identifiers. Nothing else can be requested.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum PackId {
    /// Carlito Regular and Noto Naskh Arabic Regular. Required for office layout.
    Base,
    /// Bold and italic weights.
    Weights,
    /// Caladea and Liberation Serif.
    Serif,
    /// Liberation Mono.
    Mono,
    /// Noto Sans Symbols 2.
    Symbols,
    /// Noto Emoji.
    Emoji,
}

impl PackId {
    pub const ALL: [Self; 6] = [
        Self::Base,
        Self::Weights,
        Self::Serif,
        Self::Mono,
        Self::Symbols,
        Self::Emoji,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Weights => "weights",
            Self::Serif => "serif",
            Self::Mono => "mono",
            Self::Symbols => "symbols",
            Self::Emoji => "emoji",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|pack| pack.as_str() == id)
    }

    pub const fn wire(self) -> u8 {
        match self {
            Self::Base => 1,
            Self::Weights => 2,
            Self::Serif => 3,
            Self::Mono => 4,
            Self::Symbols => 5,
            Self::Emoji => 6,
        }
    }

    pub fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        Self::ALL
            .into_iter()
            .find(|pack| pack.wire() == tag)
            .ok_or(WebErrorCode::BadFrame)
    }

    /// Only the Base pack blocks layout. The others disclose substitution when absent.
    pub const fn required(self) -> bool {
        matches!(self, Self::Base)
    }
}

/// Stable face families. The names match the runtime registration contract of
/// `nosos-text`, so native, mobile and web resolve the same faces.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FaceFamily {
    Carlito,
    NotoNaskhArabic,
    Caladea,
    LiberationSans,
    LiberationSerif,
    LiberationMono,
    NotoSansSymbols2,
    NotoEmoji,
    /// Arrows, mathematics and other signs none of the faces above has.
    NososSymbols,
}

impl FaceFamily {
    pub const ALL: [Self; 9] = [
        Self::Carlito,
        Self::NotoNaskhArabic,
        Self::Caladea,
        Self::LiberationSans,
        Self::LiberationSerif,
        Self::LiberationMono,
        Self::NotoSansSymbols2,
        Self::NotoEmoji,
        Self::NososSymbols,
    ];

    /// Registration name. Fixed by this enum, never taken from a document.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Carlito => "Carlito",
            Self::NotoNaskhArabic => "Noto Naskh Arabic",
            Self::Caladea => "Caladea",
            Self::LiberationSans => "Liberation Sans",
            Self::LiberationSerif => "Liberation Serif",
            Self::LiberationMono => "Liberation Mono",
            Self::NotoSansSymbols2 => "Noto Sans Symbols 2",
            Self::NotoEmoji => "Noto Emoji",
            Self::NososSymbols => "Nosos Symbols",
        }
    }

    pub fn wire(self) -> u8 {
        Self::ALL
            .iter()
            .position(|f| *f == self)
            .map_or(0, |i| i as u8 + 1)
    }

    pub fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        (tag as usize)
            .checked_sub(1)
            .and_then(|i| Self::ALL.get(i))
            .copied()
            .ok_or(WebErrorCode::CorruptPack)
    }
}

/// Pinned reference to one immutable pack, taken from the release manifest.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PackRef {
    pub schema: u16,
    pub id: PackId,
    pub version: u32,
    pub br_len: u32,
    pub raw_len: u32,
    pub br_sha256: [u8; 32],
    pub raw_sha256: [u8; 32],
}

impl PackRef {
    /// Check the schema and both length ceilings before touching any bytes.
    pub fn validate(&self) -> Result<(), WebErrorCode> {
        if self.schema != PACK_SCHEMA {
            return Err(WebErrorCode::BadVersion);
        }
        if self.br_len == 0 || self.raw_len == 0 || self.version == 0 {
            return Err(WebErrorCode::CorruptPack);
        }
        if self.br_len > MAX_PACK_COMPRESSED_BYTES || self.raw_len > MAX_PACK_RAW_BYTES {
            return Err(WebErrorCode::Limit);
        }
        Ok(())
    }

    /// IndexedDB key: schema, pack, version and compressed digest.
    pub fn cache_key(&self) -> String {
        let mut key = String::new();
        push_decimal(&mut key, u32::from(self.schema));
        key.push('/');
        key.push_str(self.id.as_str());
        key.push('/');
        push_decimal(&mut key, self.version);
        key.push('/');
        key.push_str(&hex(&self.br_sha256));
        key
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u16(self.schema);
        w.u8(self.id.wire());
        w.u32(self.version);
        w.u32(self.br_len);
        w.u32(self.raw_len);
        w.raw(&self.br_sha256);
        w.raw(&self.raw_sha256);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            schema: r.u16()?,
            id: PackId::from_wire(r.u8()?)?,
            version: r.u32()?,
            br_len: r.u32()?,
            raw_len: r.u32()?,
            br_sha256: r.array()?,
            raw_sha256: r.array()?,
        })
    }
}

fn push_decimal(out: &mut String, mut value: u32) {
    let mut digits = [0u8; 10];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for digit in digits[..len].iter().rev() {
        out.push(*digit as char);
    }
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Parse exactly 64 lowercase hexadecimal digits.
pub fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *slot = (digit(pair[0])? << 4) | digit(pair[1])?;
    }
    Some(out)
}

/// The only asset path shape a pack may be fetched from: a content-addressed file
/// whose name carries the fixed pack identifier and the first 12 digits of the
/// compressed digest. Arbitrary URLs, queries and other origins never match.
pub fn is_allowlisted_pack_path(path: &str, pack: &PackRef) -> bool {
    let Some(rest) = path.strip_prefix("/assets/pack-") else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(pack.id.as_str()) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('.') else {
        return false;
    };
    let Some(digest) = rest.strip_suffix(".bin") else {
        return false;
    };
    digest.len() == 12 && hex(&pack.br_sha256).starts_with(digest)
}

/// One face inside a decoded pack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackFace<'a> {
    pub family: FaceFamily,
    pub weight: u16,
    pub italic: bool,
    /// Index inside a font collection. Zero for a single font.
    pub index: u32,
    pub sha256: [u8; 32],
    pub data: &'a [u8],
}

/// A structurally valid decoded pack. Digests and font tables are checked by the worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackContents<'a> {
    pub id: PackId,
    pub version: u32,
    pub faces: Vec<PackFace<'a>>,
}

/// Parse the raw container. Every offset and length is checked, faces must be
/// contiguous, in order and non-empty, and the buffer must end exactly at the last face.
pub fn parse_container(raw: &[u8]) -> Result<PackContents<'_>, WebErrorCode> {
    let corrupt = |_| WebErrorCode::CorruptPack;
    let mut r = Reader::new(raw);
    if r.take(4).map_err(corrupt)? != PACK_MAGIC {
        return Err(WebErrorCode::CorruptPack);
    }
    if r.u16().map_err(corrupt)? != PACK_SCHEMA {
        return Err(WebErrorCode::BadVersion);
    }
    let id = PackId::from_wire(r.u8().map_err(corrupt)?).map_err(corrupt)?;
    let version = r.u32().map_err(corrupt)?;
    let count = r.u8().map_err(corrupt)? as usize;
    if count == 0 || count > MAX_PACK_FACES {
        return Err(WebErrorCode::Limit);
    }
    let mut next = CONTAINER_HEAD_LEN + count * FACE_RECORD_LEN;
    let mut faces = Vec::with_capacity(count);
    for _ in 0..count {
        let family = FaceFamily::from_wire(r.u8().map_err(corrupt)?)?;
        let weight = r.u16().map_err(corrupt)?;
        let italic = r.bool().map_err(corrupt)?;
        let index = r.u32().map_err(corrupt)?;
        let offset = r.u32().map_err(corrupt)? as usize;
        let len = r.u32().map_err(corrupt)? as usize;
        let sha256 = r.array().map_err(corrupt)?;
        if !(1..=1000).contains(&weight) || len == 0 || offset != next {
            return Err(WebErrorCode::CorruptPack);
        }
        let end = offset.checked_add(len).ok_or(WebErrorCode::CorruptPack)?;
        let data = raw.get(offset..end).ok_or(WebErrorCode::CorruptPack)?;
        next = end;
        faces.push(PackFace {
            family,
            weight,
            italic,
            index,
            sha256,
            data,
        });
    }
    if next != raw.len() {
        return Err(WebErrorCode::CorruptPack);
    }
    Ok(PackContents { id, version, faces })
}

/// Input to [`build_container`].
#[derive(Clone, Copy, Debug)]
pub struct FaceSource<'a> {
    pub family: FaceFamily,
    pub weight: u16,
    pub italic: bool,
    pub index: u32,
    pub sha256: [u8; 32],
    pub data: &'a [u8],
}

/// Assemble a raw container. Used by tooling and tests. The staged release is built
/// from the same layout by `workers/edge-gateway/scripts/build-pack.ts`.
pub fn build_container(id: PackId, version: u32, faces: &[FaceSource<'_>]) -> Vec<u8> {
    let mut w = Writer::new();
    w.raw(&PACK_MAGIC);
    w.u16(PACK_SCHEMA);
    w.u8(id.wire());
    w.u32(version);
    w.u8(faces.len().min(u8::MAX as usize) as u8);
    let mut offset = CONTAINER_HEAD_LEN + faces.len() * FACE_RECORD_LEN;
    for face in faces {
        w.u8(face.family.wire());
        w.u16(face.weight);
        w.bool(face.italic);
        w.u32(face.index);
        w.u32(offset as u32);
        w.u32(face.data.len() as u32);
        w.raw(&face.sha256);
        offset += face.data.len();
    }
    for face in faces {
        w.raw(face.data);
    }
    w.into_bytes()
}
