//! Engine-independent reviewed display lists and trusted worker response.
use crate::drive::{ItemKind, VersionId};
use alloc::{string::String, vec::Vec};

pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
pub const RENDERER: &str = "ecc19eb";
pub const FONT_PACK: &str = "f343ecd";

pub struct Line {
    pub x: f32,
    pub baseline: f32,
    pub width: f32,
    pub size: u16,
    pub text: String,
}
pub enum Paint {
    Text(Line),
    Connector {
        from: (f32, f32),
        to: (f32, f32),
    },
    Image {
        x: f32,
        y: f32,
        width: f32,
        image: RgbImage,
    },
    Unsupported,
}
pub struct Page {
    pub width: u16,
    pub height: u16,
    pub objects: Vec<Paint>,
}
/// Only static final-state pages. Callers must flag incomplete layouts.
pub enum Projection {
    Nosos {
        pages: Vec<Page>,
        truncated: bool,
    },
    Jadawel {
        headers: Vec<String>,
        rows: Vec<(bool, Vec<String>)>,
        rtl: bool,
    },
    Shara2e7 {
        slides: Vec<(bool, Page)>,
    },
    Rosoom {
        canvases: Vec<(bool, Page)>,
    },
}
impl Projection {
    pub fn kind(&self) -> ItemKind {
        match self {
            Self::Nosos { .. } => ItemKind::Nosos,
            Self::Jadawel { .. } => ItemKind::Jadawel,
            Self::Shara2e7 { .. } => ItemKind::Shara2e7,
            Self::Rosoom { .. } => ItemKind::Rosoom,
        }
    }
}
pub struct FrozenVersion {
    pub version: VersionId,
    pub projection: Projection,
}

/// Only accepted from the configured PDF worker, never a client request.
pub struct WorkerPdf {
    pub bytes: Vec<u8>,
    pub digest: [u8; 32],
    pub pages: usize,
    pub source: VersionId,
}
pub trait PdfWorker {
    fn compose(
        &self,
        input: &FrozenVersion,
        cancel: &core::sync::atomic::AtomicBool,
    ) -> Result<WorkerPdf, super::ExportError>;
}
