//! Bounded wire types for the Wathaeq PDF viewer, organizer, search and region tiling.
//!
//! These types travel inside the S01-02 [`super::frame::Envelope`] without forking the
//! worker protocol. Every collection length, string length, rotation, coordinate and
//! tile dimension is checked during decoding so untrusted headers cannot allocate or
//! overflow on `wasm32`.

use super::frame::{checked_rgba_len, Reader, Writer};
use super::WebErrorCode;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use zeroize::Zeroize;

/// Standard bounded tile dimension in device pixels (512 × 512).
pub const TILE_SIZE_PX: u32 = 512;

/// Maximum per-edge pixel bleed for seamless region stitching.
pub const MAX_BLEED_PX: u8 = 1;

/// Maximum thumbnail dimension in device pixels.
pub const MAX_THUMBNAIL_PX: u32 = 256;

/// Maximum number of page slots carried in one organizer edit.
pub const MAX_PDF_EDIT_SLOTS: usize = 2048;

/// Maximum number of page summaries carried in one inspect reply.
pub const MAX_PDF_SUMMARY_PAGES: usize = 512;

/// Maximum number of link entries carried in one inspect reply.
pub const MAX_PDF_SUMMARY_LINKS: usize = 256;

/// Maximum UTF-8 bytes in one page label.
pub const MAX_PAGE_LABEL_BYTES: usize = 64;

/// Maximum UTF-8 bytes in one classified safe link target.
pub const MAX_LINK_TARGET_BYTES: usize = 512;

/// Maximum partial reasons attached to one page or document summary.
pub const MAX_PARTIAL_REASONS: usize = 16;

/// Maximum UTF-8 bytes in one in-memory search query.
pub const MAX_SEARCH_QUERY_BYTES: usize = 512;

/// Hard upper bound on search matches returned by one bounded query.
pub const MAX_SEARCH_MATCHES: u16 = 200;

/// Maximum glyph highlight boxes returned for one search match.
pub const MAX_MATCH_RECTS: usize = 16;

/// Maximum UTF-8 bytes in one accessible search match excerpt.
pub const MAX_MATCH_SNIPPET_BYTES: usize = 160;

/// Maximum UTF-8 bytes in one transient unlock input.
pub const MAX_UNLOCK_INPUT_BYTES: usize = 256;

/// Fixed-point denominator for normalized slot-relative coordinates (`0..=1_000_000`).
pub const SLOT_COORD_UNIT: u32 = 1_000_000;

/// Fixed-point denominator for crop-box coordinates in PDF points (1/100 pt).
pub const CROP_COORD_SCALE: i32 = 100;

/// Stable 128-bit adapter identifier for one logical page slot across organizer edits.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PageSlotId(pub [u8; 16]);

impl PageSlotId {
    /// Stable 64-bit semantic node identifier derived from the slot ID.
    pub const fn semantic_id(self) -> u64 {
        u64::from_le_bytes([
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5], self.0[6], self.0[7],
        ])
    }

    /// Lowercase hexadecimal representation for local DOM attributes only.
    pub fn to_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(32);
        for byte in self.0 {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.raw(&self.0);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self(r.array()?))
    }
}

/// One live page slot in the organizer table.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Slot {
    pub id: PageSlotId,
    pub source_page: u32,
    /// Organizer rotation delta in clockwise degrees (`0`, `90`, `180`, or `270`).
    pub rotation: u16,
}

/// Fixed-point crop box in 1/100th PDF point units so non-zero crop origins never alias.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CropKey {
    pub x0_q: i32,
    pub y0_q: i32,
    pub x1_q: i32,
    pub y1_q: i32,
}

impl CropKey {
    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Self> {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return None;
        }
        let scale = f64::from(CROP_COORD_SCALE);
        let to_q = |v: f64| -> Option<i32> {
            let scaled = (v * scale).round();
            if scaled >= f64::from(i32::MIN / 2) && scaled <= f64::from(i32::MAX / 2) {
                Some(scaled as i32)
            } else {
                None
            }
        };
        let key = Self {
            x0_q: to_q(x0)?,
            y0_q: to_q(y0)?,
            x1_q: to_q(x1)?,
            y1_q: to_q(y1)?,
        };
        (key.x1_q > key.x0_q && key.y1_q > key.y0_q).then_some(key)
    }

    pub fn width_pt(self) -> f64 {
        f64::from(self.x1_q.saturating_sub(self.x0_q)) / f64::from(CROP_COORD_SCALE)
    }

    pub fn height_pt(self) -> f64 {
        f64::from(self.y1_q.saturating_sub(self.y0_q)) / f64::from(CROP_COORD_SCALE)
    }

    pub fn x0_pt(self) -> f64 {
        f64::from(self.x0_q) / f64::from(CROP_COORD_SCALE)
    }

    pub fn y0_pt(self) -> f64 {
        f64::from(self.y0_q) / f64::from(CROP_COORD_SCALE)
    }

    pub fn x1_pt(self) -> f64 {
        f64::from(self.x1_q) / f64::from(CROP_COORD_SCALE)
    }

    pub fn y1_pt(self) -> f64 {
        f64::from(self.y1_q) / f64::from(CROP_COORD_SCALE)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.i32(self.x0_q);
        w.i32(self.y0_q);
        w.i32(self.x1_q);
        w.i32(self.y1_q);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let key = Self {
            x0_q: r.i32()?,
            y0_q: r.i32()?,
            x1_q: r.i32()?,
            y1_q: r.i32()?,
        };
        if key.x1_q <= key.x0_q || key.y1_q <= key.y0_q {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(key)
    }
}

/// Render-option bitflags carried in [`TileKey::options`].
pub const TILE_OPT_INVERT_PAPER: u32 = 1 << 0;
pub const TILE_OPT_TRANSPARENT_BG: u32 = 1 << 1;
pub const TILE_OPT_GRAYSCALE: u32 = 1 << 2;
pub const TILE_OPT_THUMBNAIL: u32 = 1 << 3;

/// Cache key for one rendered PDF tile. Session, generation and view are tracked outside
/// `TileKey` in the protocol envelope.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TileKey {
    pub slot: PageSlotId,
    pub rev: u32,
    pub scale_q: u32,
    pub rotation: u16,
    pub crop: CropKey,
    pub x: u32,
    pub y: u32,
    pub options: u32,
    pub font_epoch: u32,
}

impl TileKey {
    /// IEEE-754 bit pattern of the effective `f32` render scale derived from `scale_q`.
    pub fn scale_bits(self) -> u32 {
        ((f64::from(self.scale_q) / f64::from(super::frame::Viewport::UNIT_SCALE)) as f32).to_bits()
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        self.slot.write(w);
        w.u32(self.rev);
        w.u32(self.scale_q);
        w.u16(self.rotation);
        self.crop.write(w);
        w.u32(self.x);
        w.u32(self.y);
        w.u32(self.options);
        w.u32(self.font_epoch);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let key = Self {
            slot: PageSlotId::read(r)?,
            rev: r.u32()?,
            scale_q: r.u32()?,
            rotation: read_quarter_rotation(r)?,
            crop: CropKey::read(r)?,
            x: r.u32()?,
            y: r.u32()?,
            options: r.u32()?,
            font_epoch: r.u32()?,
        };
        if key.scale_q == 0 {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(key)
    }
}

/// Bounded device-pixel region requested from the region renderer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RegionPx {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub bleed: u8,
}

impl RegionPx {
    pub fn validate(&self, max_dim: u32) -> Result<(), WebErrorCode> {
        if self.width == 0
            || self.height == 0
            || self.width > max_dim
            || self.height > max_dim
            || self.bleed > MAX_BLEED_PX
        {
            return Err(WebErrorCode::Limit);
        }
        let bleed = u32::from(self.bleed);
        let expanded_w = self
            .width
            .checked_add(bleed.saturating_mul(2))
            .ok_or(WebErrorCode::Limit)?;
        let expanded_h = self
            .height
            .checked_add(bleed.saturating_mul(2))
            .ok_or(WebErrorCode::Limit)?;
        checked_rgba_len(expanded_w, expanded_h)?;
        self.left
            .checked_add(self.width)
            .ok_or(WebErrorCode::Limit)?;
        self.top
            .checked_add(self.height)
            .ok_or(WebErrorCode::Limit)?;
        Ok(())
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.left);
        w.u32(self.top);
        w.u32(self.width);
        w.u32(self.height);
        w.u8(self.bleed);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let region = Self {
            left: r.u32()?,
            top: r.u32()?,
            width: r.u32()?,
            height: r.u32()?,
            bleed: r.u8()?,
        };
        region.validate(TILE_SIZE_PX)?;
        Ok(region)
    }
}

/// Normalized slot-relative rectangle (`0..=SLOT_COORD_UNIT`) in unrotated crop space,
/// suitable for highlight overlays, links and future anchors.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SlotRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl SlotRect {
    pub fn from_unit_f64(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        let clamp_u = |v: f64| -> u32 {
            if !v.is_finite() {
                return 0;
            }
            (v.clamp(0.0, 1.0) * f64::from(SLOT_COORD_UNIT)).round() as u32
        };
        let (a, b) = (clamp_u(x0), clamp_u(x1));
        let (c, d) = (clamp_u(y0), clamp_u(y1));
        Self {
            x0: a.min(b),
            y0: c.min(d),
            x1: a.max(b),
            y1: c.max(d),
        }
    }

    /// Transform this crop-normalized rectangle by clockwise rotation `deg` (`0/90/180/270`)
    /// into rotated normalized viewport coordinates `[0.0..=1.0]`.
    pub fn rotated_unit(self, deg: u16) -> (f64, f64, f64, f64) {
        let u = f64::from(SLOT_COORD_UNIT);
        let (x0, y0, x1, y1) = (
            f64::from(self.x0) / u,
            f64::from(self.y0) / u,
            f64::from(self.x1) / u,
            f64::from(self.y1) / u,
        );
        match deg % 360 {
            90 => (1.0 - y1, x0, 1.0 - y0, x1),
            180 => (1.0 - x1, 1.0 - y1, 1.0 - x0, 1.0 - y0),
            270 => (y0, 1.0 - x1, y1, 1.0 - x0),
            _ => (x0, y0, x1, y1),
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.x0);
        w.u32(self.y0);
        w.u32(self.x1);
        w.u32(self.y1);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let rect = Self {
            x0: r.u32()?,
            y0: r.u32()?,
            x1: r.u32()?,
            y1: r.u32()?,
        };
        if rect.x0 > rect.x1
            || rect.y0 > rect.y1
            || rect.x1 > SLOT_COORD_UNIT
            || rect.y1 > SLOT_COORD_UNIT
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(rect)
    }
}

/// Slot-based PDF organizer commands carried in [`super::frame::Command::Pdf`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PdfEdit {
    /// A bounded batch of live annotations, applied through the normal security checks.
    ImportXfdf(String),
    Reorder(Vec<PageSlotId>),
    Move {
        slot: PageSlotId,
        to: u32,
    },
    Rotate(Vec<PageSlotId>, i16),
    Delete(Vec<PageSlotId>),
    Undo,
    Redo,
}

impl PdfEdit {
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::ImportXfdf(data) => data.capacity(),
            Self::Reorder(slots) | Self::Rotate(slots, _) | Self::Delete(slots) => slots
                .capacity()
                .saturating_mul(core::mem::size_of::<PageSlotId>()),
            Self::Move { .. } | Self::Undo | Self::Redo => 0,
        }
    }

    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::ImportXfdf(data) => {
                data.starts_with("<xfdf") && data.len() <= super::frame::MAX_COMMAND_TEXT_BYTES
            }
            Self::Reorder(slots) | Self::Delete(slots) => {
                !slots.is_empty() && slots.len() <= MAX_PDF_EDIT_SLOTS
            }
            Self::Rotate(slots, delta) => {
                !slots.is_empty()
                    && slots.len() <= MAX_PDF_EDIT_SLOTS
                    && valid_rotation_delta(*delta)
            }
            Self::Move { .. } | Self::Undo | Self::Redo => true,
        }
    }

    pub const fn op_kind(&self) -> PdfOpKind {
        match self {
            Self::ImportXfdf(_) => PdfOpKind::Annotate,
            Self::Reorder(_) | Self::Move { .. } => PdfOpKind::Reorder,
            Self::Rotate(_, _) => PdfOpKind::Rotate,
            Self::Delete(_) => PdfOpKind::Delete,
            Self::Undo => PdfOpKind::Undo,
            Self::Redo => PdfOpKind::Redo,
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::ImportXfdf(data) => {
                w.u8(7);
                w.str(data);
            }
            Self::Reorder(slots) => {
                w.u8(1);
                write_slots(w, slots);
            }
            Self::Rotate(slots, delta) => {
                w.u8(2);
                write_slots(w, slots);
                w.i16(*delta);
            }
            Self::Delete(slots) => {
                w.u8(3);
                write_slots(w, slots);
            }
            Self::Undo => w.u8(4),
            Self::Redo => w.u8(5),
            Self::Move { slot, to } => {
                w.u8(6);
                slot.write(w);
                w.u32(*to);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            7 => Self::ImportXfdf(r.string(super::frame::MAX_COMMAND_TEXT_BYTES)?),
            1 => Self::Reorder(read_slots(r)?),
            2 => {
                let slots = read_slots(r)?;
                let delta = r.i16()?;
                if !valid_rotation_delta(delta) {
                    return Err(WebErrorCode::BadFrame);
                }
                Self::Rotate(slots, delta)
            }
            3 => Self::Delete(read_slots(r)?),
            4 => Self::Undo,
            5 => Self::Redo,
            6 => Self::Move {
                slot: PageSlotId::read(r)?,
                to: r.u32()?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

pub const fn valid_rotation_delta(delta: i16) -> bool {
    matches!(delta, -270 | -180 | -90 | 0 | 90 | 180 | 270)
}

fn write_slots(w: &mut Writer, slots: &[PageSlotId]) {
    w.u16(slots.len().min(u16::MAX as usize) as u16);
    for slot in slots {
        slot.write(w);
    }
}

fn read_slots(r: &mut Reader<'_>) -> Result<Vec<PageSlotId>, WebErrorCode> {
    let count = r.u16()? as usize;
    if count == 0 {
        return Err(WebErrorCode::BadFrame);
    }
    if count > MAX_PDF_EDIT_SLOTS {
        return Err(WebErrorCode::Limit);
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(PageSlotId::read(r)?);
    }
    Ok(out)
}

fn read_quarter_rotation(r: &mut Reader<'_>) -> Result<u16, WebErrorCode> {
    let rot = r.u16()?;
    if matches!(rot, 0 | 90 | 180 | 270) {
        Ok(rot)
    } else {
        Err(WebErrorCode::BadFrame)
    }
}

/// Allowlisted reason why a PDF page or document preview is partial.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PartialReason {
    None,
    PageLimit,
    ResourceLimit,
    ImageLimit,
    RecursionLimit,
    StreamLimit,
    OperationLimit,
    ResolutionClamp,
    ImageOnly,
    MissingFont,
    UnsupportedFeature,
}

const PARTIAL_REASONS: [PartialReason; 11] = [
    PartialReason::None,
    PartialReason::PageLimit,
    PartialReason::ResourceLimit,
    PartialReason::ImageLimit,
    PartialReason::RecursionLimit,
    PartialReason::StreamLimit,
    PartialReason::OperationLimit,
    PartialReason::ResolutionClamp,
    PartialReason::ImageOnly,
    PartialReason::MissingFont,
    PartialReason::UnsupportedFeature,
];

impl PartialReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PageLimit => "page_limit",
            Self::ResourceLimit => "resource_limit",
            Self::ImageLimit => "image_limit",
            Self::RecursionLimit => "recursion_limit",
            Self::StreamLimit => "stream_limit",
            Self::OperationLimit => "operation_limit",
            Self::ResolutionClamp => "resolution_clamp",
            Self::ImageOnly => "image_only",
            Self::MissingFont => "missing_font",
            Self::UnsupportedFeature => "unsupported_feature",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        PARTIAL_REASONS
            .iter()
            .copied()
            .find(|reason| reason.as_str() == code)
    }

    fn wire(self) -> u8 {
        PARTIAL_REASONS
            .iter()
            .position(|r| *r == self)
            .map_or(0, |i| i as u8)
    }

    fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        PARTIAL_REASONS
            .get(tag as usize)
            .copied()
            .ok_or(WebErrorCode::BadFrame)
    }
}

/// Allowlisted reason why a PDF is read-only or cannot be incrementally rewritten.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PdfReadOnlyReason {
    #[default]
    None,
    Signed,
    Encrypted,
    Restricted,
    PermissionDenied,
    Unsupported,
}

const READ_ONLY_REASONS: [PdfReadOnlyReason; 6] = [
    PdfReadOnlyReason::None,
    PdfReadOnlyReason::Signed,
    PdfReadOnlyReason::Encrypted,
    PdfReadOnlyReason::Restricted,
    PdfReadOnlyReason::PermissionDenied,
    PdfReadOnlyReason::Unsupported,
];

impl PdfReadOnlyReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Signed => "signed",
            Self::Encrypted => "encrypted",
            Self::Restricted => "restricted",
            Self::PermissionDenied => "permission_denied",
            Self::Unsupported => "unsupported",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        READ_ONLY_REASONS
            .iter()
            .copied()
            .find(|reason| reason.as_str() == code)
    }

    fn wire(self) -> u8 {
        READ_ONLY_REASONS
            .iter()
            .position(|r| *r == self)
            .map_or(0, |i| i as u8)
    }

    fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        READ_ONLY_REASONS
            .get(tag as usize)
            .copied()
            .ok_or(WebErrorCode::BadFrame)
    }
}

/// Allowlisted tile cache telemetry outcome.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PdfCacheOutcome {
    Hit,
    Miss,
    Evicted,
    Bypass,
}

impl PdfCacheOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Evicted => "evicted",
            Self::Bypass => "bypass",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "hit" => Some(Self::Hit),
            "miss" => Some(Self::Miss),
            "evicted" => Some(Self::Evicted),
            "bypass" => Some(Self::Bypass),
            _ => None,
        }
    }
}

/// Allowlisted PDF operation kind for telemetry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PdfOpKind {
    Annotate,
    Reorder,
    Rotate,
    Delete,
    Undo,
    Redo,
    Open,
    Unlock,
    Preflight,
    Tile,
    Thumbnail,
    SaveIdentical,
    SaveIncremental,
    SaveRefused,
    Fill,
    Crop,
    Merge,
    Redact,
}

impl PdfOpKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Annotate => "annotate",
            Self::Reorder => "reorder",
            Self::Rotate => "rotate",
            Self::Delete => "delete",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Open => "open",
            Self::Unlock => "unlock",
            Self::Preflight => "preflight",
            Self::Tile => "tile",
            Self::Thumbnail => "thumbnail",
            Self::SaveIdentical => "save_identical",
            Self::SaveIncremental => "save_incremental",
            Self::SaveRefused => "save_refused",
            Self::Fill => "fill",
            Self::Crop => "crop",
            Self::Merge => "merge",
            Self::Redact => "redact",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "annotate" => Some(Self::Annotate),
            "reorder" => Some(Self::Reorder),
            "rotate" => Some(Self::Rotate),
            "delete" => Some(Self::Delete),
            "undo" => Some(Self::Undo),
            "redo" => Some(Self::Redo),
            "open" => Some(Self::Open),
            "unlock" => Some(Self::Unlock),
            "preflight" => Some(Self::Preflight),
            "tile" => Some(Self::Tile),
            "thumbnail" => Some(Self::Thumbnail),
            "save_identical" => Some(Self::SaveIdentical),
            "save_incremental" => Some(Self::SaveIncremental),
            "save_refused" => Some(Self::SaveRefused),
            "fill" => Some(Self::Fill),
            "crop" => Some(Self::Crop),
            "merge" => Some(Self::Merge),
            "redact" => Some(Self::Redact),
            _ => None,
        }
    }
}

/// Allowlisted PDF save mode for telemetry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PdfSaveMode {
    Unchanged,
    Incremental,
    Refused,
}

impl PdfSaveMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Incremental => "incremental",
            Self::Refused => "refused",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "unchanged" => Some(Self::Unchanged),
            "incremental" => Some(Self::Incremental),
            "refused" => Some(Self::Refused),
            _ => None,
        }
    }
}

/// Security, encryption, signature and permission report for an open PDF.
///
/// `signature_verified` is always `false` pending revision-aware verification and DocMDP
/// policy. `false` never proves tampering or validity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SecurityReport {
    pub encrypted: bool,
    pub password_required: bool,
    pub has_signatures: bool,
    pub signature_count: u32,
    pub signature_verified: bool,
    pub allow_modify: bool,
    pub allow_copy: bool,
    pub allow_print: bool,
    pub restricted: bool,
    pub can_save_incremental: bool,
    pub read_only_reason: PdfReadOnlyReason,
}

impl SecurityReport {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.bool(self.encrypted);
        w.bool(self.password_required);
        w.bool(self.has_signatures);
        w.u32(self.signature_count);
        w.bool(self.signature_verified);
        w.bool(self.allow_modify);
        w.bool(self.allow_copy);
        w.bool(self.allow_print);
        w.bool(self.restricted);
        w.bool(self.can_save_incremental);
        w.u8(self.read_only_reason.wire());
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            encrypted: r.bool()?,
            password_required: r.bool()?,
            has_signatures: r.bool()?,
            signature_count: r.u32()?,
            signature_verified: r.bool()?,
            allow_modify: r.bool()?,
            allow_copy: r.bool()?,
            allow_print: r.bool()?,
            restricted: r.bool()?,
            can_save_incremental: r.bool()?,
            read_only_reason: PdfReadOnlyReason::from_wire(r.u8()?)?,
        })
    }
}

/// Classification of one PDF link annotation. Active or non-HTTPS actions are blocked.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LinkKind {
    SafeExternal,
    InternalPage(u32),
    BlockedAction,
}

/// One classified PDF link annotation anchored to a page slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PdfLink {
    pub id: u32,
    pub slot: PageSlotId,
    pub rect: SlotRect,
    pub kind: LinkKind,
    /// Non-empty only for [`LinkKind::SafeExternal`]. Never auto-fetched.
    pub target: String,
}

impl PdfLink {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.id);
        self.slot.write(w);
        self.rect.write(w);
        match self.kind {
            LinkKind::SafeExternal => {
                w.u8(1);
                w.str(&self.target);
            }
            LinkKind::InternalPage(page) => {
                w.u8(2);
                w.u32(page);
            }
            LinkKind::BlockedAction => {
                w.u8(3);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let id = r.u32()?;
        let slot = PageSlotId::read(r)?;
        let rect = SlotRect::read(r)?;
        let (kind, target) = match r.u8()? {
            1 => (LinkKind::SafeExternal, r.string(MAX_LINK_TARGET_BYTES)?),
            2 => (LinkKind::InternalPage(r.u32()?), String::new()),
            3 => (LinkKind::BlockedAction, String::new()),
            _ => return Err(WebErrorCode::BadFrame),
        };
        Ok(Self {
            id,
            slot,
            rect,
            kind,
            target,
        })
    }
}

/// Summary of one live page slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSummary {
    pub slot: PageSlotId,
    pub source_page: u32,
    pub label: String,
    pub crop: CropKey,
    /// Authoritative page width in points from the worker's `page_info` (after inherent
    /// `/Rotate`), encoded as IEEE-754 `f32::to_bits()` so shell tile grids match the worker.
    pub width_pt_bits: u32,
    /// Authoritative page height in points from the worker's `page_info` (after inherent
    /// `/Rotate`), encoded as IEEE-754 `f32::to_bits()`.
    pub height_pt_bits: u32,
    pub initial_rotation: u16,
    pub organizer_rotation: u16,
    pub image_only: bool,
    pub partial_reasons: Vec<PartialReason>,
    pub link_count: u16,
}

impl PageSummary {
    /// Effective clockwise rotation applying initial PDF rotation once, then organizer delta.
    pub const fn effective_rotation(&self) -> u16 {
        (self.initial_rotation + self.organizer_rotation) % 360
    }

    /// Worker-computed page width in points (after inherent `/Rotate`).
    pub fn width_pt(&self) -> f32 {
        f32::from_bits(self.width_pt_bits)
    }

    /// Worker-computed page height in points (after inherent `/Rotate`).
    pub fn height_pt(&self) -> f32 {
        f32::from_bits(self.height_pt_bits)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        self.slot.write(w);
        w.u32(self.source_page);
        w.str(&self.label);
        self.crop.write(w);
        w.u32(self.width_pt_bits);
        w.u32(self.height_pt_bits);
        w.u16(self.initial_rotation);
        w.u16(self.organizer_rotation);
        w.bool(self.image_only);
        write_partial_reasons(w, &self.partial_reasons);
        w.u16(self.link_count);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let slot = PageSlotId::read(r)?;
        let source_page = r.u32()?;
        let label = r.string(MAX_PAGE_LABEL_BYTES)?;
        let crop = CropKey::read(r)?;
        let width_pt_bits = r.u32()?;
        let height_pt_bits = r.u32()?;
        let w = f32::from_bits(width_pt_bits);
        let h = f32::from_bits(height_pt_bits);
        if !w.is_finite() || w <= 0.0 || !h.is_finite() || h <= 0.0 {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            slot,
            source_page,
            label,
            crop,
            width_pt_bits,
            height_pt_bits,
            initial_rotation: read_quarter_rotation(r)?,
            organizer_rotation: read_quarter_rotation(r)?,
            image_only: r.bool()?,
            partial_reasons: read_partial_reasons(r)?,
            link_count: r.u16()?,
        })
    }
}

fn write_partial_reasons(w: &mut Writer, reasons: &[PartialReason]) {
    w.u8(reasons.len().min(MAX_PARTIAL_REASONS) as u8);
    for reason in reasons.iter().take(MAX_PARTIAL_REASONS) {
        w.u8(reason.wire());
    }
}

fn read_partial_reasons(r: &mut Reader<'_>) -> Result<Vec<PartialReason>, WebErrorCode> {
    let count = r.u8()? as usize;
    if count > MAX_PARTIAL_REASONS {
        return Err(WebErrorCode::Limit);
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(PartialReason::from_wire(r.u8()?)?);
    }
    Ok(out)
}

/// Complete bounded summary of an open PDF session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PdfDocumentSummary {
    pub rev: u32,
    pub page_count: u32,
    pub security: SecurityReport,
    pub pages: Vec<PageSummary>,
    pub links: Vec<PdfLink>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub dirty: bool,
    pub has_deleted_pages: bool,
    pub partial_reasons: Vec<PartialReason>,
}

impl PdfDocumentSummary {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.rev);
        w.u32(self.page_count);
        self.security.write(w);
        w.u16(self.pages.len().min(MAX_PDF_SUMMARY_PAGES) as u16);
        for page in self.pages.iter().take(MAX_PDF_SUMMARY_PAGES) {
            page.write(w);
        }
        w.u16(self.links.len().min(MAX_PDF_SUMMARY_LINKS) as u16);
        for link in self.links.iter().take(MAX_PDF_SUMMARY_LINKS) {
            link.write(w);
        }
        w.bool(self.can_undo);
        w.bool(self.can_redo);
        w.bool(self.dirty);
        w.bool(self.has_deleted_pages);
        write_partial_reasons(w, &self.partial_reasons);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let rev = r.u32()?;
        let page_count = r.u32()?;
        let security = SecurityReport::read(r)?;
        let page_len = r.u16()? as usize;
        if page_len > MAX_PDF_SUMMARY_PAGES {
            return Err(WebErrorCode::Limit);
        }
        let mut pages = Vec::with_capacity(page_len);
        for _ in 0..page_len {
            pages.push(PageSummary::read(r)?);
        }
        let link_len = r.u16()? as usize;
        if link_len > MAX_PDF_SUMMARY_LINKS {
            return Err(WebErrorCode::Limit);
        }
        let mut links = Vec::with_capacity(link_len);
        for _ in 0..link_len {
            links.push(PdfLink::read(r)?);
        }
        Ok(Self {
            rev,
            page_count,
            security,
            pages,
            links,
            can_undo: r.bool()?,
            can_redo: r.bool()?,
            dirty: r.bool()?,
            has_deleted_pages: r.bool()?,
            partial_reasons: read_partial_reasons(r)?,
        })
    }
}

/// Bounded in-memory search query against original PDF page text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PdfSearchQuery {
    pub query: String,
    pub max_matches: u16,
    pub ignore_diacritics: bool,
}

impl PdfSearchQuery {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.str(&self.query);
        w.u16(self.max_matches);
        w.bool(self.ignore_diacritics);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let query = r.string(MAX_SEARCH_QUERY_BYTES)?;
        let max_matches = r.u16()?;
        if max_matches == 0 || max_matches > MAX_SEARCH_MATCHES {
            return Err(WebErrorCode::Limit);
        }
        Ok(Self {
            query,
            max_matches,
            ignore_diacritics: r.bool()?,
        })
    }
}

/// One search match anchored to its page slot and source UTF-8 offsets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PdfSearchMatch {
    pub slot: PageSlotId,
    pub page_index: u32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub rects: Vec<SlotRect>,
    pub snippet: String,
}

impl PdfSearchMatch {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.slot.write(w);
        w.u32(self.page_index);
        w.u32(self.byte_start);
        w.u32(self.byte_end);
        w.u8(self.rects.len().min(MAX_MATCH_RECTS) as u8);
        for rect in self.rects.iter().take(MAX_MATCH_RECTS) {
            rect.write(w);
        }
        w.str(&self.snippet);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let slot = PageSlotId::read(r)?;
        let page_index = r.u32()?;
        let byte_start = r.u32()?;
        let byte_end = r.u32()?;
        if byte_end < byte_start {
            return Err(WebErrorCode::BadFrame);
        }
        let rect_count = r.u8()? as usize;
        if rect_count > MAX_MATCH_RECTS {
            return Err(WebErrorCode::Limit);
        }
        let mut rects = Vec::with_capacity(rect_count);
        for _ in 0..rect_count {
            rects.push(SlotRect::read(r)?);
        }
        let snippet = r.string(MAX_MATCH_SNIPPET_BYTES)?;
        Ok(Self {
            slot,
            page_index,
            byte_start,
            byte_end,
            rects,
            snippet,
        })
    }
}

/// Bounded search results with explicit cap disclosure.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PdfSearchResults {
    pub rev: u32,
    pub total_matches: u32,
    pub capped: bool,
    pub matches: Vec<PdfSearchMatch>,
}

impl PdfSearchResults {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.rev);
        w.u32(self.total_matches);
        w.bool(self.capped);
        w.u16(self.matches.len().min(MAX_SEARCH_MATCHES as usize) as u16);
        for m in self.matches.iter().take(MAX_SEARCH_MATCHES as usize) {
            m.write(w);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let rev = r.u32()?;
        let total_matches = r.u32()?;
        let capped = r.bool()?;
        let count = r.u16()? as usize;
        if count > MAX_SEARCH_MATCHES as usize {
            return Err(WebErrorCode::Limit);
        }
        let mut matches = Vec::with_capacity(count);
        for _ in 0..count {
            matches.push(PdfSearchMatch::read(r)?);
        }
        Ok(Self {
            rev,
            total_matches,
            capped,
            matches,
        })
    }
}

/// Request for one bounded region tile or thumbnail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PdfTileRequest {
    pub key: TileKey,
    pub region: RegionPx,
    /// Additional viewer rotation (`0`, `90`, `180`, `270`) applied after initial + organizer.
    pub view_rotation: u16,
    /// Destination X offset on the shell canvas in physical pixels.
    pub canvas_x: i32,
    /// Destination Y offset on the shell canvas in physical pixels.
    pub canvas_y: i32,
    /// True when rendering a separately bounded whole-page thumbnail.
    pub thumbnail: bool,
}

impl PdfTileRequest {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.key.write(w);
        self.region.write(w);
        w.u16(self.view_rotation);
        w.i32(self.canvas_x);
        w.i32(self.canvas_y);
        w.bool(self.thumbnail);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let key = TileKey::read(r)?;
        let region = RegionPx::read(r)?;
        let view_rotation = read_quarter_rotation(r)?;
        let canvas_x = r.i32()?;
        let canvas_y = r.i32()?;
        let thumbnail = r.bool()?;
        if thumbnail && (region.width > MAX_THUMBNAIL_PX || region.height > MAX_THUMBNAIL_PX) {
            return Err(WebErrorCode::Limit);
        }
        Ok(Self {
            key,
            region,
            view_rotation,
            canvas_x,
            canvas_y,
            thumbnail,
        })
    }
}

/// Sanitize and validate an untrusted external PDF link target.
///
/// Only clean `https://` URLs (without embedded credentials) and `mailto:` addresses
/// are allowed. For `mailto:` links, every query parameter other than `subject` (such
/// as `attach`, `bcc`, `cc`, `body`) and any fragment are stripped. Returns `None` for
/// active, local, non-HTTPS, or malformed targets.
pub fn sanitize_safe_external_link(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_LINK_TARGET_BYTES
        || trimmed.bytes().any(|b| {
            b <= 0x20 || b == 0x7F || matches!(b, b'"' | b'\'' | b'\\' | b'`' | b'<' | b'>')
        })
    {
        return None;
    }

    if trimmed.len() > 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        let rest = &trimmed[8..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let host = authority.split(':').next().unwrap_or("");
        let valid_host = !host.is_empty()
            && host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
        if !valid_host {
            return None;
        }
        let mut out = String::with_capacity(trimmed.len());
        out.push_str("https://");
        out.push_str(rest);
        return (out.len() <= MAX_LINK_TARGET_BYTES).then_some(out);
    }

    if trimmed.len() > 7 && trimmed[..7].eq_ignore_ascii_case("mailto:") {
        let rest = &trimmed[7..];
        // Strip any URL fragment.
        let before_frag = rest.split('#').next().unwrap_or("");
        let (addr, query_opt) = match before_frag.split_once('?') {
            Some((a, q)) => (a, Some(q)),
            None => (before_frag, None),
        };
        let (local, domain) = addr.split_once('@')?;
        let valid_local = !local.is_empty()
            && local
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'));
        let valid_domain = !domain.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
        if !valid_local || !valid_domain {
            return None;
        }

        let mut kept_subject: Option<&str> = None;
        if let Some(query) = query_opt {
            for pair in query.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let Some((k, v)) = pair.split_once('=') else {
                    continue;
                };
                if k.eq_ignore_ascii_case("subject") && kept_subject.is_none() {
                    // Reject encoded CR/LF header-injection attempts in subject.
                    let lower = v.to_ascii_lowercase();
                    if lower.contains("%0a") || lower.contains("%0d") {
                        return None;
                    }
                    kept_subject = Some(v);
                }
            }
        }

        let mut out = String::with_capacity(trimmed.len());
        out.push_str("mailto:");
        out.push_str(addr);
        if let Some(subject) = kept_subject {
            out.push_str("?subject=");
            out.push_str(subject);
        }
        return (out.len() <= MAX_LINK_TARGET_BYTES).then_some(out);
    }

    None
}

/// Transient unlock input. Never formatted in `Debug`, never journaled, never persisted,
/// and scrubbed with `zeroize` on drop.
#[derive(Clone, Eq, PartialEq)]
pub struct UnlockInput(String);

impl UnlockInput {
    pub fn new(mut value: String) -> Result<Self, WebErrorCode> {
        if value.len() > MAX_UNLOCK_INPUT_BYTES {
            value.zeroize();
            return Err(WebErrorCode::Limit);
        }
        Ok(Self(value))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for UnlockInput {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for UnlockInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UnlockInput([REDACTED])")
    }
}

/// Wathaeq PDF sub-requests carried inside [`super::frame::Request::Pdf`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PdfRequest {
    Inspect,
    Unlock(UnlockInput),
    Search(PdfSearchQuery),
    RenderTile(PdfTileRequest),
    PageMeta { index: u32 },
    PageMetaBySlot(PageSlotId),
}

impl PdfRequest {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Inspect => w.u8(1),
            Self::Unlock(input) => {
                w.u8(2);
                w.str(&input.0);
            }
            Self::Search(query) => {
                w.u8(3);
                query.write(w);
            }
            Self::RenderTile(tile) => {
                w.u8(4);
                tile.write(w);
            }
            Self::PageMeta { index } => {
                w.u8(5);
                w.u32(*index);
            }
            Self::PageMetaBySlot(slot) => {
                w.u8(6);
                slot.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Inspect,
            2 => Self::Unlock(UnlockInput(r.string(MAX_UNLOCK_INPUT_BYTES)?)),
            3 => Self::Search(PdfSearchQuery::read(r)?),
            4 => Self::RenderTile(PdfTileRequest::read(r)?),
            5 => Self::PageMeta { index: r.u32()? },
            6 => Self::PageMetaBySlot(PageSlotId::read(r)?),
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Wathaeq PDF sub-replies carried inside [`super::frame::Reply::Pdf`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PdfReply {
    Document(PdfDocumentSummary),
    SearchResults(PdfSearchResults),
    PageMeta { index: u32, page: PageSummary },
}

impl PdfReply {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Document(summary) => {
                w.u8(1);
                summary.write(w);
            }
            Self::SearchResults(results) => {
                w.u8(2);
                results.write(w);
            }
            Self::PageMeta { index, page } => {
                w.u8(3);
                w.u32(*index);
                page.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Document(PdfDocumentSummary::read(r)?),
            2 => Self::SearchResults(PdfSearchResults::read(r)?),
            3 => Self::PageMeta {
                index: r.u32()?,
                page: PageSummary::read(r)?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}
