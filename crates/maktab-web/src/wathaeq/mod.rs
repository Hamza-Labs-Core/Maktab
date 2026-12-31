//! Wathaeq web PDF viewer, page organizer, search controller, semantics projector,
//! bounded tile LRU cache and viewport-center-first tile planner.
//!
//! Zero PDF engine parsing crates are linked here: all PDF parsing, rendering, search
//! and incremental writing happen inside the isolated `wathaeq` WASM worker.

pub mod organizer;
pub mod search;
pub mod semantics;
pub mod viewer;
#[cfg(target_arch = "wasm32")]
pub mod views;

use crate::small::put_in_order;
use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::pdf::{
    sanitize_safe_external_link, CropKey, LinkKind, PageSlotId, PageSummary, PdfCacheOutcome,
    PdfOpKind, PdfTileRequest, RegionPx, TileKey, TILE_SIZE_PX,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};
use std::collections::VecDeque;

/// Maximum live rendered frame cache bytes held by the viewer (32 MiB).
pub const MAX_LIVE_TILE_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Separate decode scratch allowance (4 MiB).
pub const MAX_DECODE_SCRATCH_BYTES: usize = 4 * 1024 * 1024;

/// Maximum outstanding tile transfers at once.
pub const MAX_OUTSTANDING_TRANSFERS: usize = 2;

/// Maximum page axis in device pixels (must match worker transform clamp).
pub const MAX_PAGE_AXIS_PX: u32 = 32_768;

/// Default maximum tiles queued per viewport update (visible + one margin ring).
pub const DEFAULT_MAX_QUEUED_TILES: usize = 32;

/// Parse a user-entered page number accepting ASCII (`12`), Arabic-Indic (`١٢`) and
/// Extended Arabic-Indic (`۱۲`) digits. Returns a 1-based page number within `1..=total`.
pub fn parse_page_jump(input: &str, total_pages: u32) -> Option<u32> {
    if total_pages == 0 {
        return None;
    }
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return None;
    }
    let mut value = 0u32;
    for ch in trimmed.chars() {
        let digit = match ch {
            '0'..='9' => ch as u32 - '0' as u32,
            '\u{0660}'..='\u{0669}' => ch as u32 - 0x0660,
            '\u{06F0}'..='\u{06F9}' => ch as u32 - 0x06F0,
            _ => return None,
        };
        value = value.checked_mul(10)?.checked_add(digit)?;
    }
    (value >= 1 && value <= total_pages).then_some(value)
}

/// Shell-side defense-in-depth sanitization of a PDF link target.
/// Only clean `https://` URLs and `mailto:` addresses (stripping every query parameter
/// other than `subject`) are allowed, and still require explicit user confirmation.
pub fn sanitize_viewer_link(target: &str) -> Option<String> {
    sanitize_safe_external_link(target)
}

/// Shell-side defense-in-depth classification of a PDF link target.
/// Only clean `https://` or `mailto:` URLs are allowed (and still require confirmation).
pub fn classify_viewer_link(target: &str) -> LinkKind {
    if sanitize_viewer_link(target).is_some() {
        LinkKind::SafeExternal
    } else {
        LinkKind::BlockedAction
    }
}

/// Checked rotated page dimensions in device pixels (geometry only, never allocated).
/// Uses the worker-computed `page_info` width/height and identical arithmetic to
/// `wathaeq_render::region_page_dimensions` so tile grid edges match without rounding drift.
pub fn page_device_dimensions(page: &PageSummary, view_rotation: u16, scale_q: u32) -> (u32, u32) {
    let scale_f32 = (f64::from(scale_q.max(1)) / f64::from(Viewport::UNIT_SCALE)) as f32;
    let requested = f64::from(scale_f32).max(1e-4);
    let extra_rot = (u32::from(page.organizer_rotation) + u32::from(view_rotation)) % 360;
    let (rot_w, rot_h) = match extra_rot {
        90 | 270 => (f64::from(page.height_pt()), f64::from(page.width_pt())),
        _ => (f64::from(page.width_pt()), f64::from(page.height_pt())),
    };
    let max_axis = f64::from(MAX_PAGE_AXIS_PX);
    let mut eff = requested.min(32.0);
    let mut clamped = requested > 32.0 + 1e-6;
    let max_axis_scale = (max_axis / rot_w).min(max_axis / rot_h);
    if eff > max_axis_scale {
        eff = max_axis_scale;
        clamped = true;
    }
    let w = if clamped {
        (rot_w * eff).floor()
    } else {
        (rot_w * eff).round()
    }
    .clamp(1.0, max_axis) as u32;
    let h = if clamped {
        (rot_h * eff).floor()
    } else {
        (rot_h * eff).round()
    }
    .clamp(1.0, max_axis) as u32;
    (w, h)
}

/// Plan bounded 512×512 tiles (+1 px bleed) for a page viewport:
/// 1. Visible tiles intersecting the viewport, sorted nearest viewport center first.
/// 2. One margin ring around the visible tiles, sorted nearest viewport center first,
///    capped by `max_tiles`.
#[allow(clippy::too_many_arguments)]
pub fn plan_viewport_tiles(
    page: &PageSummary,
    rev: u32,
    view_rotation: u16,
    scale_q: u32,
    font_epoch: u32,
    viewport_x: u32,
    viewport_y: u32,
    viewport_w: u32,
    viewport_h: u32,
    max_tiles: usize,
) -> Vec<PdfTileRequest> {
    if viewport_w == 0 || viewport_h == 0 || max_tiles == 0 {
        return Vec::new();
    }
    let total_rotation = ((u32::from(page.initial_rotation)
        + u32::from(page.organizer_rotation)
        + u32::from(view_rotation))
        % 360) as u16;
    let (full_w, full_h) = page_device_dimensions(page, view_rotation, scale_q);
    let cols = full_w.div_ceil(TILE_SIZE_PX);
    let rows = full_h.div_ceil(TILE_SIZE_PX);
    if cols == 0 || rows == 0 {
        return Vec::new();
    }

    let vx0 = viewport_x.min(full_w.saturating_sub(1));
    let vy0 = viewport_y.min(full_h.saturating_sub(1));
    let vx1 = vx0.saturating_add(viewport_w).min(full_w);
    let vy1 = vy0.saturating_add(viewport_h).min(full_h);
    if vx1 <= vx0 || vy1 <= vy0 {
        return Vec::new();
    }

    let vis_c0 = vx0 / TILE_SIZE_PX;
    let vis_c1 = (vx1 - 1) / TILE_SIZE_PX;
    let vis_r0 = vy0 / TILE_SIZE_PX;
    let vis_r1 = (vy1 - 1) / TILE_SIZE_PX;

    let ring_c0 = vis_c0.saturating_sub(1);
    let ring_c1 = (vis_c1 + 1).min(cols - 1);
    let ring_r0 = vis_r0.saturating_sub(1);
    let ring_r1 = (vis_r1 + 1).min(rows - 1);

    let center_x = i64::from(vx0) + i64::from(vx1 - vx0) / 2;
    let center_y = i64::from(vy0) + i64::from(vy1 - vy0) / 2;

    let mut visible = Vec::new();
    let mut margin = Vec::new();
    for r in ring_r0..=ring_r1 {
        for c in ring_c0..=ring_c1 {
            let left = c * TILE_SIZE_PX;
            let top = r * TILE_SIZE_PX;
            let width = TILE_SIZE_PX.min(full_w - left);
            let height = TILE_SIZE_PX.min(full_h - top);
            let tile_cx = i64::from(left) + i64::from(width) / 2;
            let tile_cy = i64::from(top) + i64::from(height) / 2;
            let dx = tile_cx - center_x;
            let dy = tile_cy - center_y;
            let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
            let is_visible = c >= vis_c0 && c <= vis_c1 && r >= vis_r0 && r <= vis_r1;
            let req = PdfTileRequest {
                key: TileKey {
                    slot: page.slot,
                    rev,
                    scale_q,
                    rotation: total_rotation,
                    crop: page.crop,
                    x: c,
                    y: r,
                    options: 0,
                    font_epoch,
                },
                region: RegionPx {
                    left,
                    top,
                    width,
                    height,
                    bleed: 1,
                },
                view_rotation,
                canvas_x: (i64::from(left) - i64::from(viewport_x))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                    as i32,
                canvas_y: (i64::from(top) - i64::from(viewport_y))
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                    as i32,
                thumbnail: false,
            };
            if is_visible {
                visible.push((dist_sq, req));
            } else {
                margin.push((dist_sq, req));
            }
        }
    }

    // One function for both, so that the launcher has the code for this once.
    fn nearest_first(tiles: &mut [(i64, PdfTileRequest)]) {
        let place = |(d, req): &(i64, PdfTileRequest)| (*d, req.key.y, req.key.x);
        put_in_order(tiles, |a, b| place(a) < place(b));
    }
    nearest_first(&mut visible);
    nearest_first(&mut margin);

    visible
        .into_iter()
        .chain(margin)
        .take(max_tiles)
        .map(|(_, req)| req)
        .collect()
}

/// Full cache key for Maktab's bounded LRU tile cache:
/// `(doc revision, page slot, scale bits, rotation, all RenderOptions bits, crop, font epoch,
/// region including bleed)`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TileCacheKey {
    pub rev: u32,
    pub slot: PageSlotId,
    pub scale_bits: u32,
    pub rotation: u16,
    pub options: u32,
    pub crop: CropKey,
    pub font_epoch: u32,
    pub region: RegionPx,
}

impl TileCacheKey {
    /// Construct a cache key from a protocol [`TileKey`] and [`RegionPx`] (including `bleed`).
    pub fn new(key: TileKey, region: RegionPx) -> Self {
        Self {
            rev: key.rev,
            slot: key.slot,
            scale_bits: key.scale_bits(),
            rotation: key.rotation,
            options: key.options,
            crop: key.crop,
            font_epoch: key.font_epoch,
            region,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CacheEntry<V> {
    key: TileCacheKey,
    bytes: usize,
    value: V,
}

/// Bounded LRU tile cache enforcing `<= 32 MiB` live frames and separate decode scratch.
///
/// Evicting or clearing an entry drops its stored `V`, releasing owned browser surfaces
/// such as `ImageBitmap` immediately.
#[derive(Clone, Debug)]
pub struct TileCache<V = ()> {
    max_live_bytes: usize,
    max_scratch_bytes: usize,
    live_bytes: usize,
    scratch_bytes: usize,
    peak_live_bytes: usize,
    entries: VecDeque<CacheEntry<V>>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<V> Default for TileCache<V> {
    fn default() -> Self {
        Self::new(MAX_LIVE_TILE_CACHE_BYTES, MAX_DECODE_SCRATCH_BYTES)
    }
}

impl<V> TileCache<V> {
    pub fn new(max_live_bytes: usize, max_scratch_bytes: usize) -> Self {
        Self {
            max_live_bytes,
            max_scratch_bytes,
            live_bytes: 0,
            scratch_bytes: 0,
            peak_live_bytes: 0,
            entries: VecDeque::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    pub fn scratch_bytes(&self) -> usize {
        self.scratch_bytes
    }

    pub fn peak_live_bytes(&self) -> usize {
        self.peak_live_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Look up a cached tile, promoting it to MRU and emitting hit telemetry on hit.
    pub fn get_mut(&mut self, key: &TileCacheKey) -> Option<&V> {
        if let Some(pos) = self.entries.iter().position(|e| &e.key == key) {
            if let Some(entry) = self.entries.remove(pos) {
                self.entries.push_back(entry);
            }
            self.hits = self.hits.saturating_add(1);
            tracing::info!(
                name: "pdf.tile",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::Tile.as_str(),
                cache_outcome = PdfCacheOutcome::Hit.as_str(),
                outcome = "ok",
                "pdf tile cache hit"
            );
            self.entries.back().map(|e| &e.value)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    /// Touch an existing cached tile, promoting it to MRU.
    pub fn touch(&mut self, key: &TileCacheKey) -> bool {
        self.get_mut(key).is_some()
    }

    /// Account for transient decode scratch separately from the live tile cache.
    pub fn reserve_scratch(&mut self, bytes: usize) -> Result<(), WebErrorCode> {
        let next = self
            .scratch_bytes
            .checked_add(bytes)
            .ok_or(WebErrorCode::Limit)?;
        if next > self.max_scratch_bytes {
            return Err(WebErrorCode::Limit);
        }
        self.scratch_bytes = next;
        Ok(())
    }

    pub fn release_scratch(&mut self, bytes: usize) {
        self.scratch_bytes = self.scratch_bytes.saturating_sub(bytes);
    }

    /// Evict LRU entries (dropping their surfaces) BEFORE admitting a new tile so
    /// `live_bytes <= max_live_bytes` always holds.
    pub fn admit_value(
        &mut self,
        key: TileCacheKey,
        bytes: usize,
        value: V,
    ) -> Result<Vec<TileCacheKey>, WebErrorCode> {
        if bytes == 0 || bytes > self.max_live_bytes {
            return Err(WebErrorCode::Limit);
        }
        if let Some(pos) = self.entries.iter().position(|e| e.key == key) {
            if let Some(old) = self.entries.remove(pos) {
                self.live_bytes = self.live_bytes.saturating_sub(old.bytes);
            }
        }
        let mut evicted = Vec::new();
        while self.live_bytes.saturating_add(bytes) > self.max_live_bytes {
            let Some(oldest) = self.entries.pop_front() else {
                return Err(WebErrorCode::Limit);
            };
            self.live_bytes = self.live_bytes.saturating_sub(oldest.bytes);
            self.evictions = self.evictions.saturating_add(1);
            evicted.push(oldest.key);
        }
        if !evicted.is_empty() {
            tracing::info!(
                name: "pdf.tile",
                engine = WebEngine::Wathaeq.as_str(),
                op_kind = PdfOpKind::Tile.as_str(),
                cache_outcome = PdfCacheOutcome::Evicted.as_str(),
                outcome = "evicted",
                "pdf tile cache evicted"
            );
        }
        self.live_bytes = self.live_bytes.saturating_add(bytes);
        self.peak_live_bytes = self.peak_live_bytes.max(self.live_bytes);
        self.entries.push_back(CacheEntry { key, bytes, value });
        Ok(evicted)
    }

    /// Remove all cached tiles belonging to a specific page slot.
    pub fn invalidate_slot(&mut self, slot: PageSlotId) -> usize {
        let mut removed = 0usize;
        let mut retained = VecDeque::with_capacity(self.entries.len());
        while let Some(entry) = self.entries.pop_front() {
            if entry.key.slot == slot {
                self.live_bytes = self.live_bytes.saturating_sub(entry.bytes);
                removed += 1;
            } else {
                retained.push_back(entry);
            }
        }
        self.entries = retained;
        removed
    }

    pub fn clear(&mut self) -> usize {
        let count = self.entries.len();
        self.entries.clear();
        self.live_bytes = 0;
        self.scratch_bytes = 0;
        count
    }
}

impl TileCache<()> {
    /// Admit a byte-accounted tile entry when no pixel payload is stored in this cache.
    pub fn admit(
        &mut self,
        key: TileCacheKey,
        bytes: usize,
    ) -> Result<Vec<TileCacheKey>, WebErrorCode> {
        self.admit_value(key, bytes, ())
    }
}
