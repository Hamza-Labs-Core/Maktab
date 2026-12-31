//! Wathaeq PDF viewer state machine: zoom, pan, view rotation, page jump (`١٢` & `12`),
//! active slot tracking across crash recovery, security/partial disclosures, password
//! prompt lifecycle and safe external link confirmation.

use super::{
    page_device_dimensions, parse_page_jump, plan_viewport_tiles, sanitize_viewer_link,
    DEFAULT_MAX_QUEUED_TILES,
};
use crate::commands::StepLine;
use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::pdf::{
    LinkKind, PageSlotId, PageSummary, PartialReason, PdfDocumentSummary, PdfLink,
    PdfReadOnlyReason, PdfTileRequest,
};
use std::collections::BTreeMap;

/// Minimum and maximum viewer zoom factors.
pub const MIN_ZOOM: f64 = 0.25;
pub const MAX_ZOOM: f64 = 8.0;

/// Maximum on-demand page metadata entries retained for pages beyond the initial summary window.
const MAX_EXTRA_PAGE_META: usize = 64;

/// Outcome of navigating to a page index (`0..total_pages`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageNavOutcome {
    Unchanged,
    Selected(usize),
    NeedPageMeta(usize),
}

/// Follow-up fetch requested after applying a bounded [`PdfDocumentSummary`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SummaryFollowup {
    None,
    NeedPageMetaBySlot(PageSlotId),
    /// A page jump was waiting for an answer that may be lost: ask for the page again.
    NeedPageMeta(usize),
}

/// Outcome of activating a PDF link annotation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkActivation {
    Blocked,
    NavigatedPage(usize),
    NeedPageMeta(usize),
    ConfirmExternal(String),
}

/// Complete viewer state owned by the main thread (never stores passwords).
#[derive(Clone, Debug)]
pub struct WathaeqViewerState {
    pub summary: Option<PdfDocumentSummary>,
    pub active_slot: Option<PageSlotId>,
    /// First slot in the organizer's bounded window, independent of document navigation.
    pub thumbnail_start: usize,
    pub active_index: Option<usize>,
    pub pending_page_index: Option<usize>,
    pub pending_page_slot: Option<PageSlotId>,
    pub extra_pages: BTreeMap<usize, PageSummary>,
    pub zoom: f64,
    pub dpr: f64,
    pub view_rotation: u16,
    pub scroll_x: u32,
    pub scroll_y: u32,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub font_epoch: u32,
    pub cache_live_bytes: usize,
    pub cache_peak_bytes: usize,
    pub cache_hits: u64,
    pub password_cancelled: bool,
    pub password_error: bool,
    pub pending_external_link: Option<String>,
    pub pending_delete_slot: Option<PageSlotId>,
    pub save_refused: bool,
    /// The page in view cannot be shown, whole or in part.
    pub page_failed: Option<PageFailed>,
    pub tiles_rendered: u64,
    pub stale_tiles_discarded: u64,
    /// Undo and Redo that were asked for while an edit was on its way.
    pub steps: StepLine,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageFailed {
    /// Some parts of the page are shown.
    pub partly: bool,
}

impl Default for WathaeqViewerState {
    fn default() -> Self {
        Self {
            summary: None,
            active_slot: None,
            thumbnail_start: 0,
            active_index: None,
            pending_page_index: None,
            pending_page_slot: None,
            extra_pages: BTreeMap::new(),
            zoom: 1.0,
            dpr: 1.0,
            view_rotation: 0,
            scroll_x: 0,
            scroll_y: 0,
            viewport_w: 640,
            viewport_h: 480,
            font_epoch: 1,
            cache_live_bytes: 0,
            cache_peak_bytes: 0,
            cache_hits: 0,
            password_cancelled: false,
            password_error: false,
            pending_external_link: None,
            pending_delete_slot: None,
            save_refused: false,
            page_failed: None,
            tiles_rendered: 0,
            stale_tiles_discarded: 0,
            steps: StepLine::default(),
        }
    }
}

impl WathaeqViewerState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether pages show another part of themselves than before, so that places on them,
    /// like those a search has found, are not where they were. Only the first pages of a very
    /// long document are listed. A change of the others is not seen here, so any change may
    /// be one.
    pub fn is_recropped(&self, new: &PdfDocumentSummary) -> bool {
        let Some(old) = &self.summary else {
            return false;
        };
        let unlisted = new.page_count as usize > new.pages.len();
        (unlisted && old.rev != new.rev)
            || new.pages.iter().enumerate().any(|(at, page)| {
                let same = |was: &&PageSummary| was.slot == page.slot;
                let was = old.pages.get(at).filter(same);
                let was = was.or_else(|| old.pages.iter().find(same));
                was.is_some_and(|was| was.crop != page.crop)
            })
    }

    /// Apply a freshly inspected document summary. Preserves the active page by
    /// `PageSlotId` across organizer edits and worker crash recoveries. When the active
    /// slot lies beyond the initial 512-page summary window, returns
    /// [`SummaryFollowup::NeedPageMetaBySlot`] so the shell resolves its new live index
    /// by slot identity rather than guessing the old index.
    ///
    /// A page jump still waiting for its metadata outlives the summary. A worker restart
    /// drops the request, and the summary of the recovered document is then the first
    /// answer: the jump is asked for again, on the last page if the document got shorter.
    pub fn on_summary(&mut self, summary: PdfDocumentSummary) -> SummaryFollowup {
        let rev_changed = self
            .summary
            .as_ref()
            .is_some_and(|old| old.rev != summary.rev);
        if rev_changed {
            self.cache_live_bytes = 0;
            self.extra_pages.clear();
        }
        if !summary.security.password_required {
            self.password_cancelled = false;
            self.password_error = false;
        }
        let jump = self
            .pending_page_index
            .filter(|_| self.active_slot.is_some());
        let mut followup = SummaryFollowup::None;
        if let Some(current) = self.active_slot {
            if let Some(pos) = summary.pages.iter().position(|p| p.slot == current) {
                self.active_index = Some(pos);
                self.pending_page_index = None;
                self.pending_page_slot = None;
            } else if (summary.page_count as usize) > summary.pages.len() {
                self.pending_page_slot = Some(current);
                self.pending_page_index = None;
                followup = SummaryFollowup::NeedPageMetaBySlot(current);
            } else {
                self.active_slot = summary.pages.first().map(|p| p.slot);
                self.active_index = (!summary.pages.is_empty()).then_some(0);
                self.pending_page_index = None;
                self.pending_page_slot = None;
            }
        } else {
            self.active_slot = summary.pages.first().map(|p| p.slot);
            self.active_index = (!summary.pages.is_empty()).then_some(0);
            self.pending_page_index = None;
            self.pending_page_slot = None;
        }
        self.pending_delete_slot = None;
        self.save_refused = false;
        self.summary = Some(summary);
        if let Some(index) = jump {
            let last = (self.total_pages() as usize).saturating_sub(1);
            match self.select_page_index(index.min(last)) {
                PageNavOutcome::NeedPageMeta(index) => {
                    followup = SummaryFollowup::NeedPageMeta(index);
                }
                PageNavOutcome::Selected(_) => followup = SummaryFollowup::None,
                PageNavOutcome::Unchanged => {}
            }
        }
        followup
    }

    /// Apply on-demand page metadata for a page beyond the initial summary window.
    /// Returns `true` if this metadata satisfied the pending active page jump or slot resolve.
    /// Never clears a newer `pending_page_index` when a superseded by-slot lookup arrives.
    pub fn on_page_meta(&mut self, index: usize, page: PageSummary) -> bool {
        if self.extra_pages.len() >= MAX_EXTRA_PAGE_META && !self.extra_pages.contains_key(&index) {
            self.extra_pages.clear();
        }
        let slot = page.slot;
        self.extra_pages.insert(index, page);
        if self.pending_page_index == Some(index) {
            self.active_slot = Some(slot);
            self.active_index = Some(index);
            self.pending_page_index = None;
            self.pending_page_slot = None;
            self.scroll_x = 0;
            self.scroll_y = 0;
            true
        } else if self.pending_page_index.is_some() {
            // A newer explicit index jump is in flight; keep it intact.
            false
        } else if self.pending_page_slot == Some(slot)
            || (self.pending_page_slot.is_none() && self.active_slot == Some(slot))
        {
            self.active_slot = Some(slot);
            self.active_index = Some(index);
            self.pending_page_slot = None;
            self.scroll_x = 0;
            self.scroll_y = 0;
            true
        } else {
            false
        }
    }

    /// Handle a failed on-demand `PageMeta` or `PageMetaBySlot` fetch (for example when
    /// an active slot beyond page 512 was deleted) by falling back to a valid page.
    pub fn on_page_meta_failed(&mut self) -> PageNavOutcome {
        let was_slot_lookup = self.pending_page_slot.take().is_some();
        if !was_slot_lookup {
            return PageNavOutcome::Unchanged;
        }
        self.pending_page_index = None;
        let total = self.total_pages() as usize;
        if total == 0 {
            self.active_slot = None;
            self.active_index = None;
            return PageNavOutcome::Unchanged;
        }
        let fallback = self.active_index.unwrap_or(0).min(total - 1);
        self.select_page_index(fallback)
    }

    /// Worker restarted after a trap: drop cached tile accounting, keep active slot and
    /// viewport, and re-arm the password prompt if the document requires unlock.
    pub fn on_worker_restarted(&mut self) {
        self.cache_live_bytes = 0;
        self.extra_pages.clear();
        self.password_cancelled = false;
        self.password_error = false;
        self.pending_delete_slot = None;
        self.steps.clear();
    }

    pub fn pages(&self) -> &[PageSummary] {
        self.summary
            .as_ref()
            .map_or(&[], |summary| summary.pages.as_slice())
    }

    /// Total live page count in the document (may exceed `pages().len()` past 512 pages).
    pub fn total_pages(&self) -> u32 {
        self.summary.as_ref().map_or(0, |s| s.page_count)
    }

    pub fn page_at(&self, index: usize) -> Option<&PageSummary> {
        self.pages()
            .get(index)
            .or_else(|| self.extra_pages.get(&index))
    }

    pub fn active_page_index(&self) -> Option<usize> {
        if self.pending_page_slot.is_some() {
            return None;
        }
        if let Some(slot) = self.active_slot {
            if let Some(pos) = self.pages().iter().position(|p| p.slot == slot) {
                return Some(pos);
            }
            if let Some(idx) = self.active_index {
                if self.extra_pages.get(&idx).is_some_and(|p| p.slot == slot) {
                    return Some(idx);
                }
            }
        }
        self.active_index
            .filter(|&i| i < self.total_pages() as usize)
    }

    pub fn active_page(&self) -> Option<&PageSummary> {
        let idx = self.active_page_index()?;
        self.page_at(idx)
    }

    pub fn select_page_index(&mut self, index: usize) -> PageNavOutcome {
        let total = self.total_pages() as usize;
        if index >= total {
            return PageNavOutcome::Unchanged;
        }
        if let Some(slot) = self.page_at(index).map(|p| p.slot) {
            self.active_slot = Some(slot);
            self.active_index = Some(index);
            self.pending_page_index = None;
            self.pending_page_slot = None;
            self.scroll_x = 0;
            self.scroll_y = 0;
            PageNavOutcome::Selected(index)
        } else {
            self.pending_page_index = Some(index);
            self.pending_page_slot = None;
            PageNavOutcome::NeedPageMeta(index)
        }
    }

    pub fn select_slot(&mut self, slot: PageSlotId) -> bool {
        if let Some(pos) = self.pages().iter().position(|p| p.slot == slot) {
            self.active_slot = Some(slot);
            self.active_index = Some(pos);
            self.pending_page_index = None;
            self.scroll_x = 0;
            self.scroll_y = 0;
            true
        } else if let Some((&idx, _)) = self.extra_pages.iter().find(|(_, p)| p.slot == slot) {
            self.active_slot = Some(slot);
            self.active_index = Some(idx);
            self.pending_page_index = None;
            self.scroll_x = 0;
            self.scroll_y = 0;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> PageNavOutcome {
        let Some(idx) = self.active_page_index() else {
            return PageNavOutcome::Unchanged;
        };
        if idx > 0 {
            self.select_page_index(idx - 1)
        } else {
            PageNavOutcome::Unchanged
        }
    }

    pub fn next_page(&mut self) -> PageNavOutcome {
        let Some(idx) = self.active_page_index() else {
            return PageNavOutcome::Unchanged;
        };
        if idx + 1 < self.total_pages() as usize {
            self.select_page_index(idx + 1)
        } else {
            PageNavOutcome::Unchanged
        }
    }

    /// Jump to any page `1..=total_pages()` entered with ASCII (`12`) or Arabic-Indic (`١٢`) digits.
    pub fn jump_to_input(&mut self, raw: &str) -> PageNavOutcome {
        let total = self.total_pages();
        let Some(one_based) = parse_page_jump(raw, total) else {
            return PageNavOutcome::Unchanged;
        };
        self.select_page_index((one_based - 1) as usize)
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
        page_device_dimensions(page, self.view_rotation, self.effective_scale_q())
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

    /// Keep the visible organizer previews inside the same bounded queue.
    pub fn append_thumbnails(&self, tiles: &mut Vec<PdfTileRequest>) {
        let Some(summary) = self.summary.as_ref() else {
            return;
        };
        if tiles.is_empty() || self.is_locked() {
            return;
        }
        for page in self.pages().iter().skip(self.thumbnail_start).take(9) {
            if tiles.len() >= DEFAULT_MAX_QUEUED_TILES {
                break;
            }
            let (w, h) = page_device_dimensions(page, 0, Viewport::UNIT_SCALE);
            let scale = (224 * Viewport::UNIT_SCALE / w.max(h).max(1)).max(1);
            let (width, height) = page_device_dimensions(page, 0, scale);
            if width.max(height) > maktab_protocol::web::pdf::MAX_THUMBNAIL_PX {
                continue;
            }
            if let Some(mut tile) = plan_viewport_tiles(
                page,
                summary.rev,
                0,
                scale,
                self.font_epoch,
                0,
                0,
                width,
                height,
                1,
            )
            .pop()
            {
                tile.thumbnail = true;
                tile.key.options |= maktab_protocol::web::pdf::TILE_OPT_THUMBNAIL;
                tiles.push(tile);
            }
        }
    }

    /// Record real pixel-cache statistics after presenting or hitting cached tiles.
    pub fn record_cache_stats(
        &mut self,
        live_bytes: usize,
        peak_bytes: usize,
        hits: u64,
        tiles_drawn: u64,
    ) {
        self.cache_live_bytes = live_bytes;
        self.cache_peak_bytes = self.cache_peak_bytes.max(peak_bytes);
        self.cache_hits = hits;
        self.tiles_rendered = self.tiles_rendered.saturating_add(tiles_drawn);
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
                match self.select_page_index(target_idx as usize) {
                    PageNavOutcome::Selected(idx) => LinkActivation::NavigatedPage(idx),
                    PageNavOutcome::NeedPageMeta(idx) => LinkActivation::NeedPageMeta(idx),
                    PageNavOutcome::Unchanged => LinkActivation::Blocked,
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
