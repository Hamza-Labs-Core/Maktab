//! Worker-side font pack installation.
//!
//! The shell transfers a verified copy of the opaque Brotli bytes. Nothing is trusted
//! here: lengths and digests are rechecked, decompression is bounded before and while
//! it runs, every face is validated, and a pack is registered atomically or not at all.
//! No font is embedded in the worker binary and no system font is ever consulted.

use crate::sfnt::{Layout, Sfnt};
use crate::slant::slanted;
use maktab_protocol::web::pack::{
    parse_container, FaceFamily, PackId, PackRef, MAX_PACK_COMPRESSED_BYTES, MAX_PACK_RAW_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::OnceLock;

/// Largest single decoded face (16 MiB), matching the native text registry.
const MAX_FACE_BYTES: usize = 16 << 20;

/// Most faces in one font collection.
const MAX_COLLECTION_FACES: u32 = 64;

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// One validated, registered face.
#[derive(Clone, Debug)]
pub struct Face {
    pub family: FaceFamily,
    pub weight: u16,
    pub italic: bool,
    pub index: u32,
    pub units_per_em: u16,
    /// Table offsets found once at installation. Lookups never parse the font again.
    layout: Layout,
    data: Vec<u8>,
    /// The same letters leaning, made when an engine first needs them.
    slanted: OnceLock<Option<Vec<u8>>>,
}

/// One face as the text engine gets it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineFace<'a> {
    /// The family it stands for.
    pub family: FaceFamily,
    pub weight: u16,
    pub italic: bool,
    pub index: u32,
    pub data: &'a [u8],
}

/// The families the engine looks for besides Carlito, each for well-known fonts: Cambria,
/// Arial, Times New Roman and Courier New.
const LATIN_FAMILIES: [FaceFamily; 4] = [
    FaceFamily::Caladea,
    FaceFamily::LiberationSans,
    FaceFamily::LiberationSerif,
    FaceFamily::LiberationMono,
];

/// A glyph resolved from the installed faces, before shaping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Glyph {
    pub family: FaceFamily,
    pub id: u16,
    pub advance: u16,
    pub units_per_em: u16,
}

/// Result of one installation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Installed {
    pub id: PackId,
    /// False when the identical pack was already registered.
    pub fresh: bool,
}

/// Faces registered at runtime from verified packs.
#[derive(Debug, Default)]
pub struct FontStore {
    packs: Vec<(PackId, u32, Vec<Face>)>,
    epoch: u32,
}

/// Decompress Brotli with a hard output ceiling. A stream that would exceed
/// `raw_len` is abandoned as soon as it does. A short stream is corrupt.
pub fn decompress_bounded(compressed: &[u8], raw_len: usize) -> Result<Vec<u8>, WebErrorCode> {
    if raw_len > MAX_PACK_RAW_BYTES as usize {
        return Err(WebErrorCode::Limit);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(raw_len)
        .map_err(|_| WebErrorCode::Limit)?;
    let mut reader = brotli_decompressor::Decompressor::new(compressed, 4096);
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n > raw_len {
                    return Err(WebErrorCode::Limit);
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(_) => return Err(WebErrorCode::CorruptPack),
        }
    }
    if out.len() != raw_len {
        return Err(WebErrorCode::CorruptPack);
    }
    Ok(out)
}

/// Structural checks before a parser sees the bytes.
fn validate_font_data(data: &[u8], index: u32) -> Result<(), WebErrorCode> {
    if data.is_empty() || data.len() > MAX_FACE_BYTES {
        return Err(WebErrorCode::Limit);
    }
    if data.starts_with(b"ttcf") {
        if data.len() < 12 {
            return Err(WebErrorCode::CorruptPack);
        }
        let version = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let declared = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
        if !matches!(version, 0x0001_0000 | 0x0002_0000)
            || declared == 0
            || declared > MAX_COLLECTION_FACES
            || index >= declared
            || data.len() < 12 + declared as usize * 4
        {
            return Err(WebErrorCode::CorruptPack);
        }
    } else if index != 0 {
        return Err(WebErrorCode::CorruptPack);
    }
    Ok(())
}

impl Face {
    /// The validated font file, for an engine that shapes with it.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    fn named(&self, family: FaceFamily, weight: u16) -> EngineFace<'_> {
        EngineFace {
            family,
            weight,
            italic: self.italic,
            index: self.index,
            data: &self.data,
        }
    }

    /// Italic letters made from these upright ones.
    fn slanted(&self) -> Option<EngineFace<'_>> {
        let data = self.slanted.get_or_init(|| slanted(&self.data));
        Some(EngineFace {
            family: self.family,
            weight: self.weight,
            italic: true,
            index: 0,
            data: data.as_deref()?,
        })
    }

    fn parse(&self) -> Option<Sfnt<'_>> {
        self.layout.view(&self.data)
    }

    fn glyph(&self, ch: char) -> Option<Glyph> {
        let face = self.parse()?;
        let id = face.glyph_index(ch)?;
        Some(Glyph {
            family: self.family,
            id,
            advance: face.advance(id),
            units_per_em: self.units_per_em,
        })
    }
}

impl FontStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Incremented whenever the set of faces changes. Geometry from an older epoch
    /// is obsolete.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn has(&self, id: PackId) -> bool {
        self.packs.iter().any(|(pack, _, _)| *pack == id)
    }

    pub fn faces(&self) -> impl Iterator<Item = &Face> {
        self.packs.iter().flat_map(|(_, _, faces)| faces.iter())
    }

    /// What the text engine is to know: every face, and those made from them.
    ///
    /// - Arabic in bold. The Arabic face is a variable font, and the engine sets it to the
    ///   weight it is registered with.
    /// - Carlito in italic, made from its upright letters. There is no download for it, and
    ///   the engine makes none itself. Arabic stays upright, as on the desktop: the engine
    ///   never asks for an italic Arabic face.
    /// - Carlito again under the name of each Latin family that is not here, once it is
    ///   here in more than its regular letters. A text in Arial or Times New Roman asks for
    ///   one of these. Without any face of its family, the engine takes the regular Carlito,
    ///   bold or italic or not.
    pub fn engine_faces(&self) -> Vec<EngineFace<'_>> {
        let all = |family: FaceFamily| self.faces().filter(move |face| face.family == family);
        let bold = |family| all(family).any(|face| face.weight >= 600 && !face.italic);
        let mut out: Vec<_> = self
            .faces()
            .map(|face| face.named(face.family, face.weight))
            .collect();
        if !bold(FaceFamily::NotoNaskhArabic) {
            let naskh =
                all(FaceFamily::NotoNaskhArabic).find(|face| face.weight == 400 && !face.italic);
            out.extend(naskh.map(|face| face.named(face.family, 700)));
        }
        let has_italic =
            |weight| all(FaceFamily::Carlito).any(|face| face.weight == weight && face.italic);
        out.extend(
            all(FaceFamily::Carlito)
                .filter(|face| !face.italic && !has_italic(face.weight))
                .filter_map(Face::slanted),
        );
        let carlito: Vec<_> = out
            .iter()
            .filter(|face| face.family == FaceFamily::Carlito)
            .cloned()
            .collect();
        if carlito.len() > 1 {
            for family in LATIN_FAMILIES {
                if all(family).next().is_none() {
                    out.extend(carlito.iter().map(|face| EngineFace {
                        family,
                        ..face.clone()
                    }));
                }
            }
        }
        out
    }

    /// First installed face that maps this character. Base faces are searched first.
    pub fn glyph(&self, ch: char) -> Option<Glyph> {
        self.faces().find_map(|face| face.glyph(ch))
    }

    /// Verify and register one pack. On any failure the store is unchanged.
    pub fn install(&mut self, key: &PackRef, compressed: &[u8]) -> Result<Installed, WebErrorCode> {
        key.validate()?;
        if compressed.len() > MAX_PACK_COMPRESSED_BYTES as usize {
            return Err(WebErrorCode::Limit);
        }
        if compressed.len() != key.br_len as usize || sha256(compressed) != key.br_sha256 {
            return Err(WebErrorCode::CorruptPack);
        }
        if let Some((_, version, _)) = self.packs.iter().find(|(id, _, _)| *id == key.id) {
            // The same pinned pack again is idempotent. A different version of an
            // installed pack would change outlines under existing geometry.
            return if *version == key.version {
                Ok(Installed {
                    id: key.id,
                    fresh: false,
                })
            } else {
                Err(WebErrorCode::Conflict)
            };
        }
        let raw = decompress_bounded(compressed, key.raw_len as usize)?;
        if sha256(&raw) != key.raw_sha256 {
            return Err(WebErrorCode::CorruptPack);
        }
        let contents = parse_container(&raw)?;
        if contents.id != key.id || contents.version != key.version {
            return Err(WebErrorCode::CorruptPack);
        }
        let mut faces = Vec::with_capacity(contents.faces.len());
        for face in &contents.faces {
            validate_font_data(face.data, face.index)?;
            if sha256(face.data) != face.sha256 {
                return Err(WebErrorCode::CorruptPack);
            }
            let layout = Layout::parse(face.data, face.index).ok_or(WebErrorCode::CorruptPack)?;
            faces.push(Face {
                family: face.family,
                weight: face.weight,
                italic: face.italic,
                index: face.index,
                units_per_em: layout.units_per_em(),
                layout,
                data: face.data.to_vec(),
                slanted: OnceLock::new(),
            });
        }
        if key.id == PackId::Base {
            // Office metrics and Arabic shaping both depend on these two faces.
            let covers = |family: FaceFamily, ch: char| {
                faces.iter().any(|face| {
                    face.family == family
                        && face.weight == 400
                        && !face.italic
                        && face.glyph(ch).is_some()
                })
            };
            if !covers(FaceFamily::Carlito, 'A') || !covers(FaceFamily::NotoNaskhArabic, 'ع') {
                return Err(WebErrorCode::CorruptPack);
            }
        }
        // Base faces resolve first regardless of installation order.
        if key.id == PackId::Base {
            self.packs.insert(0, (key.id, key.version, faces));
        } else {
            self.packs.push((key.id, key.version, faces));
        }
        self.epoch = self.epoch.wrapping_add(1).max(1);
        Ok(Installed {
            id: key.id,
            fresh: true,
        })
    }
}
