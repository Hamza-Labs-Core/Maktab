//! Wathaeq PDF viewer state machine: zoom, pan, view rotation, page jump (`١٢` & `12`),
//! active slot tracking across crash recovery, security/partial disclosures, password
//! prompt lifecycle and safe external link confirmation.

use super::{
    page_device_dimensions, parse_page_jump, plan_viewport_tiles, sanitize_viewer_link, TileCache,
    TileCacheKey, DEFAULT_MAX_QUEUED_TILES,
};
use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::pdf::{
    LinkKind, PageSlotId, PageSummary, PartialReason, PdfDocumentSummary, PdfLink,
    PdfReadOnlyReason, PdfTileRequest, RegionPx, TileKey,
};

/// Minimum and maximum viewer zoom factors.
pub const MIN_ZOOM: f64 = 0.25;
pub const MAX_ZOOM: f64 = 8.0;

/// Outcome of activating a PDF link annotation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkActivation {
    Blocked,
    NavigatedPage(usize),
    ConfirmExternal(String),
}

/// Complete viewer state owned by the main thread (never stores passwords).
#[derive(Clone, Debug)]
pub struct WathaeqViewerState {
    pub summary: Option<PdfDocumentSummary>,
    pub active_slot: Option<PageSlotId>,
    pub zoom: f64,
    pub dpr: f64,
    pub view_rotation: u16,
    pub scroll_x: u32,
    pub scroll_y: u32,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub font_epoch: u32,
    pub cache: TileCache,
    pub password_cancelled: bool,
    pub password_error: bool,
    pub pending_external_link: Option<String>,
    pub pending_delete_slot: Option<PageSlotId>,
    pub save_refused: bool,
    pub tiles_rendered: u64,
    pub stale_tiles_discarded: u64,
}

impl Default for WathaeqViewerState {
    fn default() -> Self {
        Self {
            summary: None,
            active_slot: None,
            zoom: 1.0,
            dpr: 1.0,
            view_rotation: 0,
            scroll_x: 0,
            scroll_y: 0,
            viewport_w: 640,
            viewport_h: 480,
            font_epoch: 1,
            cache: TileCache::default(),
            password_cancelled: false,
            password_error: false,
            pending_external_link: None,
            pending_delete_slot: None,
            save_refused: false,
            tiles_rendered: 0,
            stale_tiles_discarded: 0,
        }
    }
}

impl WathaeqViewerState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Apply a freshly inspected document summary. Preserves the active page by
    /// `PageSlotId` across organizer edits and worker crash recoveries.
    pub fn on_summary(&mut self, summary: PdfDocumentSummary) {
        let rev_changed = self
            .summary
            .as_ref()
            .is_some_and(|old| old.rev != summary.rev);
        if rev_changed {
            self.cache.clear();
        }
        if !summary.security.password_required {
            self.password_cancelled = false;
            self.password_error = false;
        }
        if let Some(current) = self.active_slot {
            if !summary.pages.iter().any(|p| p.slot == current) {
                self.active_slot = summary.pages.first().map(|p| p.slot);
            }
        } else {
            self.active_slot = summary.pages.first().map(|p| p.slot);
        }
        self.pending_delete_slot = None;
        self.save_refused = false;
        self.summary = Some(summary);
    }

    /// Worker restarted after a trap: drop cached tile accounting, keep active slot and
    /// viewport, and re-arm the password prompt if the document requires unlock.
    pub fn on_worker_restarted(&mut self) {
        self.cache.clear();
        self.password_cancelled = false;
        self.password_error = false;
        self.pending_delete_slot = None;
    }

    pub fn pages(&self) -> &[PageSummary] {
        self.summary
            .as_ref()
            .map_or(&[], |summary| summary.pages.as_slice())
    }

    pub fn active_page_index(&self) -> Option<usize> {
        let slot = self.active_slot?;
        self.pages().iter().position(|p| p.slot == slot)
    }

    pub fn active_page(&self) -> Option<&PageSummary> {
        let idx = self.active_page_index()?;
        self.pages().get(idx)
    }

    pub fn select_page_index(&mut self, index: usize) -> Option<PageSlotId> {
        let slot = self.pages().get(index)?.slot;
        self.active_slot = Some(slot);
        self.scroll_x = 0;
        self.scroll_y = 0;
        Some(slot)
    }

    pub fn select_slot(&mut self, slot: PageSlotId) -> bool {
        if self.pages().iter().any(|p| p.slot == slot) {
            self.active_slot = Some(slot);
            self.scroll_x = 0;
            self.scroll_y = 0;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> bool {
        let Some(idx) = self.active_page_index() else {
            return false;
        };
        if idx > 0 {
            self.select_page_index(idx - 1).is_some()
        } else {
            false
        }
    }

    pub fn next_page(&mut self) -> bool {
        let Some(idx) = self.active_page_index() else {
            return false;
        };
        if idx + 1 < self.pages().len() {
            self.select_page_index(idx + 1).is_some()
        } else {
            false
        }
    }

    /// Jump to a page entered with ASCII (`12`) or Arabic-Indic (`١٢`) digits.
    pub fn jump_to_input(&mut self, raw: &str) -> Option<usize> {
        let total = self.pages().len() as u32;
        let one_based = parse_page_jump(raw, total)?;
        let idx = (one_based - 1) as usize;
        self.select_page_index(idx)?;
        Some(idx)
    }

    pub fn set_zoom(&mut self, zoom: f64) {
        if zoom.is_finite() {
            self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        }
    }

    pub fn zoom_in(&mut self) {
        self.set_zoom((self.zoom * 1.25 * 100.0).round() / 100.0);
    }

    pub fn zoom_out(&mut self) {
        self.set_zoom((self.zoom / 1.25 * 100.0).round() / 100.0);
    }

    pub fn rotate_view_cw(&mut self) {
        self.view_rotation = (self.view_rotation + 90) % 360;
        self.scroll_x = 0;
        self.scroll_y = 0;
    }

    pub fn pan_by(&mut self, dx: i32, dy: i32) {
        let (max_x, max_y) = self.max_scroll();
        let nx = (i64::from(self.scroll_x) + i64::from(dx)).clamp(0, i64::from(max_x)) as u32;
        let ny = (i64::from(self.scroll_y) + i64::from(dy)).clamp(0, i64::from(max_y)) as u32;
        self.scroll_x = nx;
        self.scroll_y = ny;
    }

    pub fn effective_scale_q(&self) -> u32 {
        let eff = (self.zoom * self.dpr.clamp(1.0, 3.0)).clamp(0.1, 32.0);
        (eff * f64::from(Viewport::UNIT_SCALE)).round().max(1.0) as u32
    }

    pub fn active_page_device_size(&self) -> (u32, u32) {
        let Some(page) = self.active_page() else {
            return (self.viewport_w, self.viewport_h);
        };
        let total_rot = ((u32::from(page.initial_rotation)
            + u32::from(page.organizer_rotation)
            + u32::from(self.view_rotation))
            % 360) as u16;
        page_device_dimensions(page.crop, total_rot, self.effective_scale_q())
    }

    pub fn max_scroll(&self) -> (u32, u32) {
        let (full_w, full_h) = self.active_page_device_size();
        (
            full_w.saturating_sub(self.viewport_w),
            full_h.saturating_sub(self.viewport_h),
        )
    }

    /// Plan visible + one-margin-ring 512 px tiles for the active page.
    pub fn plan_active_tiles(&self) -> Vec<PdfTileRequest> {
        let Some(summary) = self.summary.as_ref() else {
            return Vec::new();
        };
        if summary.security.password_required {
            return Vec::new();
        }
        let Some(page) = self.active_page() else {
            return Vec::new();
        };
        plan_viewport_tiles(
            page,
            summary.rev,
            self.view_rotation,
            self.effective_scale_q(),
            self.font_epoch,
            self.scroll_x,
            self.scroll_y,
            self.viewport_w,
            self.viewport_h,
            DEFAULT_MAX_QUEUED_TILES,
        )
    }

    /// Admit a rendered tile into the bounded 32 MiB LRU cache.
    pub fn record_tile_admitted(&mut self, key: TileKey, region: RegionPx, bytes: usize) {
        let _ = self.cache.admit(TileCacheKey::new(key, region), bytes);
        self.tiles_rendered = self.tiles_rendered.saturating_add(1);
    }

    pub fn record_stale_tile_discarded(&mut self) {
        self.stale_tiles_discarded = self.stale_tiles_discarded.saturating_add(1);
    }

    pub fn needs_password_prompt(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|s| s.security.password_required && !self.password_cancelled)
    }

    pub fn is_locked(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|s| s.security.password_required)
    }

    pub fn can_organize(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| {
            !s.security.password_required
                && s.security.can_save_incremental
                && s.security.allow_modify
                && !s.security.has_signatures
                && !s.security.encrypted
                && !s.security.restricted
        })
    }

    pub fn can_export_copy(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| {
            !s.security.password_required
                && !s.security.encrypted
                && !s.security.restricted
                && !s.security.has_signatures
                && s.security.allow_copy
        })
    }

    pub fn read_only_reason(&self) -> PdfReadOnlyReason {
        self.summary
            .as_ref()
            .map_or(PdfReadOnlyReason::None, |s| s.security.read_only_reason)
    }

    pub fn has_partial_warning(&self) -> bool {
        !self.all_partial_reasons().is_empty()
    }

    pub fn all_partial_reasons(&self) -> Vec<PartialReason> {
        let mut out = Vec::new();
        if let Some(summary) = self.summary.as_ref() {
            for &r in &summary.partial_reasons {
                if r != PartialReason::None && !out.contains(&r) {
                    out.push(r);
                }
            }
        }
        if let Some(page) = self.active_page() {
            for &r in &page.partial_reasons {
                if r != PartialReason::None && !out.contains(&r) {
                    out.push(r);
                }
            }
        }
        out
    }

    pub fn active_page_links(&self) -> Vec<PdfLink> {
        let (Some(summary), Some(slot)) = (self.summary.as_ref(), self.active_slot) else {
            return Vec::new();
        };
        summary
            .links
            .iter()
            .filter(|link| link.slot == slot)
            .cloned()
            .collect()
    }

    /// Activate one classified link annotation. Active/unsafe actions are blocked;
    /// safe external links always require explicit user confirmation.
    pub fn activate_link(&mut self, link: &PdfLink) -> LinkActivation {
        match link.kind {
            LinkKind::BlockedAction => LinkActivation::Blocked,
            LinkKind::InternalPage(target_idx) => {
                if self.select_page_index(target_idx as usize).is_some() {
                    LinkActivation::NavigatedPage(target_idx as usize)
                } else {
                    LinkActivation::Blocked
                }
            }
            LinkKind::SafeExternal => {
                if let Some(target) = sanitize_viewer_link(&link.target) {
                    self.pending_external_link = Some(target.clone());
                    LinkActivation::ConfirmExternal(target)
                } else {
                    LinkActivation::Blocked
                }
            }
        }
    }

    pub fn cancel_external_link(&mut self) {
        self.pending_external_link = None;
    }

    pub fn active_effective_rotation(&self) -> u16 {
        self.active_page().map_or(self.view_rotation, |p| {
            ((u32::from(p.initial_rotation)
                + u32::from(p.organizer_rotation)
                + u32::from(self.view_rotation))
                % 360) as u16
        })
    }
}
