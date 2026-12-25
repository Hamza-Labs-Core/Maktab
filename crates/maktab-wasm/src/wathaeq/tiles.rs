//! Bounded region tiling, invertible PDF-to-device transforms and seamless bleed clipping
//! backed by upstream `wathaeq-render`.
//!
//! Full rotated page dimensions are computed strictly as checked geometry. The renderer
//! allocates only the clipped 512×512 device-pixel tile plus 1-pixel per-edge bleed,
//! translates the page transform by the negative expanded tile origin, and clips back to
//! the exact interior. Never allocates a page-sized backing surface or renders-full-then-crops.

use maktab_protocol::web::frame::checked_rgba_len;
use maktab_protocol::web::pdf::{
    CropKey, PartialReason, RegionPx, SlotRect, MAX_THUMBNAIL_PX, TILE_OPT_GRAYSCALE,
    TILE_OPT_INVERT_PAPER, TILE_OPT_THUMBNAIL, TILE_OPT_TRANSPARENT_BG, TILE_SIZE_PX,
};
use maktab_protocol::web::WebErrorCode;
use std::sync::atomic::{AtomicBool, Ordering};
use wathaeq_core::{
    Document, Error as WathaeqError, PreflightReport, PreflightViolation, Rect as WathaeqRect,
};
use wathaeq_render::{
    region_page_dimensions, region_preflight, render_checked, render_region_checked_with_preflight,
    PartialReason as WathaeqPartialReason, RegionPx as WathaeqRegionPx, RenderCache,
    RenderOptions as WathaeqRenderOptions, MAX_REGION_SCALE,
};

/// Maximum single-axis device pixel dimension before clamping resolution.
pub const MAX_PAGE_AXIS_PX: u32 = wathaeq_render::MAX_REGION_PAGE_AXIS_PX;

/// Maximum safe whole-page reference size (1 MP) for unit-test stitching and thumbnails.
pub const MAX_WHOLE_PAGE_REF_PX: u32 = 1_000_000;

/// Map upstream `wathaeq-core` errors into bounded Maktab web error codes.
pub fn map_wathaeq_error(err: &WathaeqError) -> WebErrorCode {
    match err {
        WathaeqError::PasswordRequired => WebErrorCode::Permission,
        WathaeqError::InputTooLarge { .. } | WathaeqError::BudgetExceeded(_) => WebErrorCode::Limit,
        WathaeqError::Cancelled => WebErrorCode::Cancelled,
        WathaeqError::PageOutOfBounds { .. } => WebErrorCode::Conflict,
        // Nothing on the web asks for text to be written. If it did, the file is not to blame.
        WathaeqError::EncryptionUnsupported(_) | WathaeqError::NoTextWriting => {
            WebErrorCode::Unsupported
        }
        WathaeqError::InvalidPdf(_) => WebErrorCode::BadFrame,
        _ => WebErrorCode::BadFrame,
    }
}

/// Map upstream preflight violations to allowlisted Maktab partial-preview reasons.
pub const fn map_preflight_violation(v: PreflightViolation) -> PartialReason {
    match v {
        PreflightViolation::DecodeBudget => PartialReason::StreamLimit,
        PreflightViolation::ImageTooLarge => PartialReason::ImageLimit,
        PreflightViolation::OpBudget => PartialReason::OperationLimit,
        PreflightViolation::XObjectDepth => PartialReason::RecursionLimit,
    }
}

/// Map upstream render partial reasons to allowlisted Maktab partial-preview reasons.
pub const fn map_render_partial_reason(r: WathaeqPartialReason) -> PartialReason {
    match r {
        WathaeqPartialReason::PixelBudgetClamped => PartialReason::ResolutionClamp,
        WathaeqPartialReason::DecodeBudget => PartialReason::StreamLimit,
        WathaeqPartialReason::ImageTooLarge => PartialReason::ImageLimit,
        WathaeqPartialReason::OpBudget => PartialReason::OperationLimit,
        WathaeqPartialReason::XObjectDepth => PartialReason::RecursionLimit,
        WathaeqPartialReason::UnsupportedFont => PartialReason::MissingFont,
        WathaeqPartialReason::ImageDecodeFailure
        | WathaeqPartialReason::UnresolvedAnnotationAppearance
        | WathaeqPartialReason::UnknownWarning => PartialReason::UnsupportedFeature,
        _ => PartialReason::UnsupportedFeature,
    }
}

/// Invertible transform between PDF user space (Y-up, possibly non-zero crop origin)
/// and rotated top-left-origin device pixels (Y-down).
#[derive(Clone, Copy, Debug)]
pub struct PageTransform {
    pub crop_x0: f64,
    pub crop_y0: f64,
    pub crop_x1: f64,
    pub crop_y1: f64,
    pub crop_w: f64,
    pub crop_h: f64,
    /// Total clockwise rotation `(initial + organizer + view) % 360`.
    pub total_rotation: u16,
    /// Effective device-pixel scale (`zoom * dpr`), possibly clamped.
    pub scale: f64,
    /// Full rotated page width in device pixels (checked geometry only).
    pub full_w_px: u32,
    /// Full rotated page height in device pixels (checked geometry only).
    pub full_h_px: u32,
    /// True when scale was clamped to stay inside [`MAX_PAGE_AXIS_PX`].
    pub clamped: bool,
}

impl PageTransform {
    /// Build a checked transform applying `initial_rotation` once, then `organizer_rotation`,
    /// then `view_rotation`. Uses identical rounding to `wathaeq_render::region_page_dimensions`.
    pub fn new(
        crop: CropKey,
        initial_rotation: u16,
        organizer_rotation: u16,
        view_rotation: u16,
        requested_scale: f64,
    ) -> Result<Self, WebErrorCode> {
        if !requested_scale.is_finite() || requested_scale <= 0.0 {
            return Err(WebErrorCode::BadFrame);
        }
        if !matches!(initial_rotation, 0 | 90 | 180 | 270)
            || !matches!(organizer_rotation, 0 | 90 | 180 | 270)
            || !matches!(view_rotation, 0 | 90 | 180 | 270)
        {
            return Err(WebErrorCode::BadFrame);
        }
        let crop_x0 = crop.x0_pt();
        let crop_y0 = crop.y0_pt();
        let crop_x1 = crop.x1_pt();
        let crop_y1 = crop.y1_pt();
        let crop_w = crop_x1 - crop_x0;
        let crop_h = crop_y1 - crop_y0;
        if crop_w <= 0.0 || crop_h <= 0.0 {
            return Err(WebErrorCode::BadFrame);
        }

        let total_rotation = ((u32::from(initial_rotation)
            + u32::from(organizer_rotation)
            + u32::from(view_rotation))
            % 360) as u16;
        let (rot_w, rot_h) = match total_rotation {
            90 | 270 => (crop_h, crop_w),
            _ => (crop_w, crop_h),
        };

        let max_axis = f64::from(MAX_PAGE_AXIS_PX);
        let mut scale = requested_scale.min(MAX_REGION_SCALE);
        let mut clamped = requested_scale > MAX_REGION_SCALE + 1e-6;
        let max_axis_scale = (max_axis / rot_w).min(max_axis / rot_h);
        if scale > max_axis_scale {
            scale = max_axis_scale;
            clamped = true;
        }
        let full_w_px = if clamped {
            (rot_w * scale).floor()
        } else {
            (rot_w * scale).round()
        }
        .clamp(1.0, max_axis) as u32;
        let full_h_px = if clamped {
            (rot_h * scale).floor()
        } else {
            (rot_h * scale).round()
        }
        .clamp(1.0, max_axis) as u32;

        Ok(Self {
            crop_x0,
            crop_y0,
            crop_x1,
            crop_y1,
            crop_w,
            crop_h,
            total_rotation,
            scale,
            full_w_px,
            full_h_px,
            clamped,
        })
    }

    /// Forward transform: PDF user space `(px, py)` -> rotated device pixels `(dx, dy)`.
    pub fn pdf_to_device(&self, px: f64, py: f64) -> (f64, f64) {
        let u = px - self.crop_x0;
        let v = self.crop_y1 - py;
        let (rx, ry) = match self.total_rotation {
            90 => (self.crop_h - v, u),
            180 => (self.crop_w - u, self.crop_h - v),
            270 => (v, self.crop_w - u),
            _ => (u, v),
        };
        (rx * self.scale, ry * self.scale)
    }

    /// Exact inverse transform: rotated device pixels `(dx, dy)` -> PDF user space `(px, py)`.
    pub fn device_to_pdf(&self, dx: f64, dy: f64) -> (f64, f64) {
        let rx = dx / self.scale;
        let ry = dy / self.scale;
        let (u, v) = match self.total_rotation {
            90 => (ry, self.crop_h - rx),
            180 => (self.crop_w - rx, self.crop_h - ry),
            270 => (self.crop_w - ry, rx),
            _ => (rx, ry),
        };
        (self.crop_x0 + u, self.crop_y1 - v)
    }

    /// Transform a PDF-space axis-aligned rectangle `[x0, y0, x1, y1]` into device pixels.
    pub fn pdf_rect_to_device(&self, rect: [f64; 4]) -> [f64; 4] {
        let corners = [
            self.pdf_to_device(rect[0], rect[1]),
            self.pdf_to_device(rect[2], rect[1]),
            self.pdf_to_device(rect[0], rect[3]),
            self.pdf_to_device(rect[2], rect[3]),
        ];
        let mut x0 = f64::INFINITY;
        let mut y0 = f64::INFINITY;
        let mut x1 = f64::NEG_INFINITY;
        let mut y1 = f64::NEG_INFINITY;
        for (x, y) in corners {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        [x0, y0, x1, y1]
    }
}

/// Convert a PDF-space rectangle `[x0, y0, x1, y1]` to normalized unrotated slot-relative
/// coordinates `[0..=SLOT_COORD_UNIT]` relative to `crop`.
pub fn pdf_rect_to_slot_rect(crop: CropKey, rect: [f64; 4]) -> SlotRect {
    let cw = crop.width_pt().max(1e-6);
    let ch = crop.height_pt().max(1e-6);
    let u0 = (rect[0] - crop.x0_pt()) / cw;
    let u1 = (rect[2] - crop.x0_pt()) / cw;
    let v0 = (crop.y1_pt() - rect[3]) / ch;
    let v1 = (crop.y1_pt() - rect[1]) / ch;
    SlotRect::from_unit_f64(u0, v0, u1, v1)
}

/// Convert a Wathaeq rendered-page-space rectangle (top-left origin, AFTER inherent `/Rotate`)
/// back into unrotated crop-normalized [`SlotRect`] coordinates so `SlotRect::rotated_unit`
/// produces exact highlight and link boxes across every combination of initial, organizer
/// and viewer rotation.
pub fn rendered_rect_to_slot_rect(
    page_w: f32,
    page_h: f32,
    initial_rotation: u16,
    rect: WathaeqRect,
) -> SlotRect {
    let pw = f64::from(page_w).max(1e-6);
    let ph = f64::from(page_h).max(1e-6);
    let rx0 = (f64::from(rect.x) / pw).clamp(0.0, 1.0);
    let ry0 = (f64::from(rect.y) / ph).clamp(0.0, 1.0);
    let rx1 = (f64::from(rect.x + rect.w) / pw).clamp(0.0, 1.0);
    let ry1 = (f64::from(rect.y + rect.h) / ph).clamp(0.0, 1.0);
    let (x0, y0, x1, y1) = match initial_rotation % 360 {
        90 => (ry0, 1.0 - rx1, ry1, 1.0 - rx0),
        180 => (1.0 - rx1, 1.0 - ry1, 1.0 - rx0, 1.0 - ry0),
        270 => (1.0 - ry1, rx0, 1.0 - ry0, rx1),
        _ => (rx0, ry0, rx1, ry1),
    };
    SlotRect::from_unit_f64(x0, y0, x1, y1)
}

/// Options supplied to [`RegionRenderer::render_region_checked`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderOptions {
    pub organizer_rotation: u16,
    pub view_rotation: u16,
    pub invert_paper: bool,
    pub transparent_bg: bool,
    pub grayscale: bool,
    pub thumbnail: bool,
}

impl RenderOptions {
    /// Decode all tile render options from the protocol `TileKey::options` bitmask.
    pub fn from_option_bits(
        organizer_rotation: u16,
        view_rotation: u16,
        bits: u32,
        thumbnail: bool,
    ) -> Self {
        Self {
            organizer_rotation,
            view_rotation,
            invert_paper: (bits & TILE_OPT_INVERT_PAPER) != 0,
            transparent_bg: (bits & TILE_OPT_TRANSPARENT_BG) != 0,
            grayscale: (bits & TILE_OPT_GRAYSCALE) != 0,
            thumbnail: thumbnail || (bits & TILE_OPT_THUMBNAIL) != 0,
        }
    }

    fn extra_rotation(self) -> u16 {
        ((u32::from(self.organizer_rotation) + u32::from(self.view_rotation)) % 360) as u16
    }

    fn to_upstream(self) -> WathaeqRenderOptions {
        WathaeqRenderOptions {
            rotation: self.extra_rotation(),
            invert_paper: self.invert_paper,
            transparent_bg: self.transparent_bg,
            grayscale: self.grayscale,
        }
    }
}

/// Straight-alpha RGBA8 pixels clipped to the requested interior region.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderedRegion {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub rgba: Vec<u8>,
    pub partial: bool,
    pub partial_reasons: Vec<PartialReason>,
    /// Peak bytes allocated by the expanded render surface (`(w + 2*bleed) * (h + 2*bleed) * 4`).
    pub scratch_alloc_bytes: usize,
}

/// Upstream-aligned bounded region renderer contract.
pub trait RegionRenderer {
    fn render_region_checked(
        &self,
        doc: &Document,
        page: usize,
        scale: f32,
        options: RenderOptions,
        region: RegionPx,
        cancel: &AtomicBool,
    ) -> Result<RenderedRegion, WebErrorCode>;
}

/// Pure-Rust bounded region renderer backed by `wathaeq_render::render_region_checked`.
#[derive(Clone, Copy, Debug, Default)]
pub struct WathaeqRegionRenderer;

impl WathaeqRegionRenderer {
    /// Render one bounded region reusing a per-page [`PreflightReport`] and a shared
    /// [`RenderCache`], avoiding redundant per-tile `preflight_page` walks.
    #[allow(clippy::too_many_arguments)]
    pub fn render_region_with_preflight<'a>(
        &self,
        doc: &'a Document,
        page: usize,
        scale: f32,
        options: RenderOptions,
        region: RegionPx,
        preflight: &PreflightReport,
        cancel: &AtomicBool,
        cache: &RenderCache<'a>,
    ) -> Result<RenderedRegion, WebErrorCode> {
        if cancel.load(Ordering::Relaxed) {
            return Err(WebErrorCode::Cancelled);
        }
        let max_dim = if options.thumbnail {
            MAX_THUMBNAIL_PX
        } else {
            TILE_SIZE_PX
        };
        region.validate(max_dim)?;
        if !matches!(options.organizer_rotation, 0 | 90 | 180 | 270)
            || !matches!(options.view_rotation, 0 | 90 | 180 | 270)
        {
            return Err(WebErrorCode::BadFrame);
        }
        let extra_rot = options.extra_rotation();
        let (full_w, full_h, _) = region_page_dimensions(doc, page, scale, extra_rot)
            .map_err(|e| map_wathaeq_error(&e))?;
        if region.left >= full_w || region.top >= full_h {
            return Err(WebErrorCode::Limit);
        }

        let upstream_opts = options.to_upstream();
        let upstream_region = WathaeqRegionPx {
            left: region.left,
            top: region.top,
            width: region.width,
            height: region.height,
            bleed: region.bleed,
        };
        let rendered = render_region_checked_with_preflight(
            doc,
            page,
            scale,
            upstream_opts,
            upstream_region,
            preflight,
            cancel,
            cache,
        )
        .map_err(|e| map_wathaeq_error(&e))?;

        let stride = rendered.width.checked_mul(4).ok_or(WebErrorCode::Limit)?;
        let bleed_pad = u32::from(region.bleed).saturating_mul(2);
        let exp_w = rendered
            .width
            .checked_add(bleed_pad)
            .ok_or(WebErrorCode::Limit)?;
        let exp_h = rendered
            .height
            .checked_add(bleed_pad)
            .ok_or(WebErrorCode::Limit)?;
        let scratch_alloc_bytes = checked_rgba_len(exp_w, exp_h)? as usize;

        let mut partial_reasons = Vec::new();
        for reason in rendered.reasons {
            let mapped = map_render_partial_reason(reason);
            if !partial_reasons.contains(&mapped) {
                partial_reasons.push(mapped);
            }
        }
        if rendered.resolution_clamped && !partial_reasons.contains(&PartialReason::ResolutionClamp)
        {
            partial_reasons.push(PartialReason::ResolutionClamp);
        }
        let partial = rendered.partial || !partial_reasons.is_empty();

        Ok(RenderedRegion {
            width: rendered.width,
            height: rendered.height,
            stride,
            rgba: rendered.rgba,
            partial,
            partial_reasons,
            scratch_alloc_bytes,
        })
    }
}

impl RegionRenderer for WathaeqRegionRenderer {
    fn render_region_checked(
        &self,
        doc: &Document,
        page: usize,
        scale: f32,
        options: RenderOptions,
        region: RegionPx,
        cancel: &AtomicBool,
    ) -> Result<RenderedRegion, WebErrorCode> {
        let preflight = region_preflight(doc, page, cancel).map_err(|e| map_wathaeq_error(&e))?;
        let cache = RenderCache::new();
        self.render_region_with_preflight(
            doc, page, scale, options, region, &preflight, cancel, &cache,
        )
    }
}

/// Small-page reference render (strictly capped at 1 MP) delegating directly to
/// `wathaeq_render::render_checked` for tile-stitching verification tests.
pub fn render_whole_page_reference(
    doc: &Document,
    page: usize,
    scale: f32,
    options: RenderOptions,
) -> Result<RenderedRegion, WebErrorCode> {
    let extra_rot = options.extra_rotation();
    let (full_w, full_h, _) =
        region_page_dimensions(doc, page, scale, extra_rot).map_err(|e| map_wathaeq_error(&e))?;
    let px = u64::from(full_w)
        .checked_mul(u64::from(full_h))
        .ok_or(WebErrorCode::Limit)?;
    if px > u64::from(MAX_WHOLE_PAGE_REF_PX) {
        return Err(WebErrorCode::Limit);
    }
    let cancel = AtomicBool::new(false);
    let rendered = render_checked(doc, page, scale, options.to_upstream(), &cancel)
        .map_err(|e| map_wathaeq_error(&e))?;
    let stride = rendered.width.checked_mul(4).ok_or(WebErrorCode::Limit)?;
    let scratch_alloc_bytes = rendered.rgba.len();
    let mut partial_reasons = Vec::new();
    for reason in rendered.reasons {
        let mapped = map_render_partial_reason(reason);
        if !partial_reasons.contains(&mapped) {
            partial_reasons.push(mapped);
        }
    }
    if rendered.resolution_clamped && !partial_reasons.contains(&PartialReason::ResolutionClamp) {
        partial_reasons.push(PartialReason::ResolutionClamp);
    }
    let partial = rendered.partial || !partial_reasons.is_empty();
    Ok(RenderedRegion {
        width: rendered.width,
        height: rendered.height,
        stride,
        rgba: rendered.rgba,
        partial,
        partial_reasons,
        scratch_alloc_bytes,
    })
}
