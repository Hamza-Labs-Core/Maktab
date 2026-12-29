//! PDF. The engine draws regions itself, bleed included.

use super::{DocumentEngine, Raster};
use crate::error::MobileError;
use crate::pixels::premultiply;
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use maktab_protocol::mobile::{MIB, TILE_BLEED_PX};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use wathaeq_core::{Document, Error, Limits, PreflightReport};
use wathaeq_render::{
    region_page_dimensions, region_preflight, render_region_checked_with_preflight, RegionPx,
    RenderCache, RenderOptions,
};

/// Preflight reports kept, one for each page in view.
const MAX_REPORTS: usize = 8;

/// The strict profile of untrusted files with the memory of a phone. A larger picture is
/// left out, and the tile says that it is partial.
pub(crate) fn mobile_limits() -> Limits {
    Limits {
        max_input_bytes: crate::source::MAX_INPUT_BYTES as usize,
        max_stream_bytes: (24 * MIB) as usize,
        max_total_decompressed_bytes: (64 * MIB) as usize,
        max_image_pixels: 8_000_000,
        max_render_pixels: 1_048_576,
        max_stand_in_bytes: (16 * MIB) as usize,
        ..Limits::attachment()
    }
    .clamped()
}

pub(crate) fn fault(error: &Error) -> MobileError {
    match error {
        Error::InputTooLarge { .. } | Error::BudgetExceeded(_) => MobileError::BudgetExceeded,
        Error::PasswordRequired | Error::CertificateRequired { .. } => MobileError::KeyLocked,
        Error::PageOutOfBounds { .. } => MobileError::Stale,
        Error::Cancelled => MobileError::Cancelled,
        _ => MobileError::Unsupported,
    }
}

pub(super) struct WathaeqEngine {
    document: Document,
    /// For signatures, which cover the exact bytes of the file.
    bytes: Vec<u8>,
    reports: BTreeMap<u32, PreflightReport>,
}

impl WathaeqEngine {
    pub(super) fn open(bytes: Vec<u8>) -> Result<Self, MobileError> {
        let document = Document::open(bytes.clone(), mobile_limits()).map_err(|e| fault(&e))?;
        if document.page_count() == 0 {
            return Err(MobileError::Unsupported);
        }
        Ok(Self {
            document,
            bytes,
            reports: BTreeMap::new(),
        })
    }
}

impl DocumentEngine for WathaeqEngine {
    fn surfaces(&self) -> Vec<Surface> {
        (0..self.document.page_count())
            .filter_map(|page| self.document.page_info(page).ok())
            .map(|page| {
                Surface::page(
                    f64::from(page.width),
                    f64::from(page.height),
                    Rounding::Nearest,
                    false,
                )
            })
            .collect()
    }

    fn truncated(&self) -> bool {
        self.document.total_pages() > self.document.page_count()
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        let page = surface as usize;
        let scale = scale_of(zoom_milli);
        let (width, height, clamped) =
            region_page_dimensions(&self.document, page, scale, 0).map_err(|e| fault(&e))?;
        if clamped || (width, height) != size {
            // The grid of the host would not be the grid of the engine.
            return Err(MobileError::BudgetExceeded);
        }
        if !self.reports.contains_key(&surface) {
            let report = region_preflight(&self.document, page, cancel).map_err(|e| fault(&e))?;
            while self.reports.len() >= MAX_REPORTS {
                self.reports.pop_first();
            }
            self.reports.insert(surface, report);
        }
        let report = &self.reports[&surface];
        let region = RegionPx {
            left: rect.x,
            top: rect.y,
            width: rect.width,
            height: rect.height,
            bleed: TILE_BLEED_PX as u8,
        };
        // Decoded pictures and fonts go when the tile is done: a cache that outlives it would
        // hold memory that no permit counts.
        let cache = RenderCache::new();
        let drawn = render_region_checked_with_preflight(
            &self.document,
            page,
            scale,
            RenderOptions::default(),
            region,
            report,
            cancel,
            &cache,
        )
        .map_err(|e| fault(&e))?;
        if (drawn.width, drawn.height) != (rect.width, rect.height) {
            return Err(MobileError::Internal);
        }
        let mut rgba = drawn.rgba;
        premultiply(&mut rgba);
        Ok(Raster {
            width: drawn.width,
            height: drawn.height,
            rgba,
            partial: drawn.partial,
        })
    }

    fn trim(&mut self) {
        self.reports.clear();
    }

    fn original(&self) -> Option<&[u8]> {
        Some(&self.bytes)
    }
}
