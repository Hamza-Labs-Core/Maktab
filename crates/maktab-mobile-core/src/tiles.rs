//! Tile geometry, viewport planning and the least-recently-used tile cache.

use crate::error::{lock, MobileError};
use crate::pixels::PixelSlab;
use maktab_protocol::mobile::{TILE_BLEED_PX, TILE_EDGE_LOW_MEMORY, TILE_EDGE_NORMAL};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Smallest zoom, in thousandths of a pixel for one unit of the surface.
pub const MIN_ZOOM_MILLI: u32 = 50;
/// Largest zoom, in the same measure.
pub const MAX_ZOOM_MILLI: u32 = 8_000;
/// Longest side of a page in pixels, at any zoom.
const MAX_AXIS_PX: f64 = 32_768.0;
/// Longest side of a worksheet, which is drawn from its own coordinates and not from one page.
const MAX_SHEET_AXIS_PX: f64 = 1_000_000_000.0;

/// How an engine turns the size of a page into whole pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rounding {
    Nearest,
    Up,
}

/// One page, sheet, slide or diagram page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// Points for pages and slides, logical pixels for sheets and diagrams.
    pub width: f64,
    pub height: f64,
    pub rounding: Rounding,
    /// The document itself runs from right to left. Tiles stay physical all the same.
    pub rtl: bool,
    pub sheet: bool,
}

impl Surface {
    pub fn page(width: f64, height: f64, rounding: Rounding, rtl: bool) -> Self {
        Self {
            width,
            height,
            rounding,
            rtl,
            sheet: false,
        }
    }

    /// The largest zoom whose picture still has a bounded address space.
    pub fn max_zoom_milli(&self) -> u32 {
        let axis = if self.sheet {
            MAX_SHEET_AXIS_PX
        } else {
            MAX_AXIS_PX
        };
        let longest = self.width.max(self.height).max(1.0);
        // One pixel less, so that rounding up never passes the limit.
        let zoom = ((axis - 1.0) / longest * 1000.0).floor();
        (zoom as u32).clamp(MIN_ZOOM_MILLI, MAX_ZOOM_MILLI)
    }

    /// Whole pixels of the surface, or an error for a zoom out of range.
    pub fn pixels(&self, zoom_milli: u32) -> Result<(u32, u32), MobileError> {
        let sound = |side: f64| side.is_finite() && side > 0.0;
        if !sound(self.width) || !sound(self.height) || zoom_milli < MIN_ZOOM_MILLI {
            return Err(MobileError::Unsupported);
        }
        if zoom_milli > self.max_zoom_milli() {
            return Err(MobileError::BudgetExceeded);
        }
        let scale = f64::from(scale_of(zoom_milli));
        let side = |length: f64| {
            let length = length * scale;
            let whole = match self.rounding {
                Rounding::Nearest => length.round(),
                Rounding::Up => length.ceil(),
            };
            whole.max(1.0) as u32
        };
        Ok((side(self.width), side(self.height)))
    }
}

/// Pixels for one unit.
pub fn scale_of(zoom_milli: u32) -> f32 {
    zoom_milli as f32 / 1000.0
}

/// A tile of one surface at one zoom. Column 0 is at the physical left, also in Arabic.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, uniffi::Record)]
pub struct TileKey {
    pub surface: u32,
    pub zoom_milli: u32,
    pub col: u32,
    pub row: u32,
}

/// A rectangle in pixels of the surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    /// The rectangle with its bleed, cut at the edges of the surface.
    pub fn with_bleed(self, surface: (u32, u32)) -> Self {
        let left = self.x.saturating_sub(TILE_BLEED_PX);
        let top = self.y.saturating_sub(TILE_BLEED_PX);
        let right = (self.x + self.width + TILE_BLEED_PX).min(surface.0);
        let bottom = (self.y + self.height + TILE_BLEED_PX).min(surface.1);
        Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }
}

/// Edge of the tiles of this device.
pub const fn tile_edge(low_memory: bool) -> u32 {
    if low_memory {
        TILE_EDGE_LOW_MEMORY
    } else {
        TILE_EDGE_NORMAL
    }
}

/// Where a tile is, or `None` when it is outside the surface.
pub fn tile_rect(surface: (u32, u32), edge: u32, col: u32, row: u32) -> Option<PixelRect> {
    let x = col.checked_mul(edge).filter(|x| *x < surface.0)?;
    let y = row.checked_mul(edge).filter(|y| *y < surface.1)?;
    Some(PixelRect {
        x,
        y,
        width: edge.min(surface.0 - x),
        height: edge.min(surface.1 - y),
    })
}

/// A tile of a viewport with its place in the queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Planned {
    pub key: TileKey,
    pub rect: PixelRect,
    /// Smaller comes first.
    pub priority: u32,
}

/// The tiles that a viewport touches, those at its centre first, and with `ring` the tiles
/// around it after all visible ones.
pub fn plan_viewport(
    surface_index: u32,
    zoom_milli: u32,
    surface: (u32, u32),
    edge: u32,
    view: PixelRect,
    ring: bool,
) -> Vec<Planned> {
    let right = view.x.saturating_add(view.width).min(surface.0);
    let bottom = view.y.saturating_add(view.height).min(surface.1);
    if view.x >= right || view.y >= bottom || edge == 0 {
        return Vec::new();
    }
    let cols = (view.x / edge, (right - 1) / edge);
    let rows = (view.y / edge, (bottom - 1) / edge);
    let margin = u32::from(ring);
    let last = ((surface.0 - 1) / edge, (surface.1 - 1) / edge);
    let centre = (
        i64::from(view.x) + i64::from(right - view.x) / 2,
        i64::from(view.y) + i64::from(bottom - view.y) / 2,
    );
    let mut tiles = Vec::new();
    // A viewport is a screen, so this is a handful of tiles. A nonsensical one stops early.
    'rows: for row in rows.0.saturating_sub(margin)..=(rows.1 + margin).min(last.1) {
        for col in cols.0.saturating_sub(margin)..=(cols.1 + margin).min(last.0) {
            if tiles.len() >= 4096 {
                break 'rows;
            }
            let Some(rect) = tile_rect(surface, edge, col, row) else {
                continue;
            };
            let visible = (cols.0..=cols.1).contains(&col) && (rows.0..=rows.1).contains(&row);
            let away = |start: u32, length: u32, middle: i64| {
                let distance = (i64::from(start) + i64::from(length) / 2 - middle).unsigned_abs();
                // In sixteenths of a tile, so that a small move does not reorder everything.
                (distance * 16 / u64::from(edge)).min(20_000)
            };
            let (dx, dy) = (
                away(rect.x, rect.width, centre.0),
                away(rect.y, rect.height, centre.1),
            );
            let distance = u32::try_from(dx * dx + dy * dy).unwrap_or(PREFETCH - 1);
            tiles.push(Planned {
                key: TileKey {
                    surface: surface_index,
                    zoom_milli,
                    col,
                    row,
                },
                rect,
                priority: if visible {
                    distance.min(PREFETCH - 1)
                } else {
                    PREFETCH.saturating_add(distance)
                },
            });
        }
    }
    tiles.sort_by_key(|tile| (tile.priority, tile.key.row, tile.key.col));
    tiles
}

/// Priorities from here on are only a guess about the next movement.
pub const PREFETCH: u32 = 1 << 30;

/// What makes a cached tile the same picture.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CacheKey {
    pub session: u64,
    pub revision: u64,
    pub tile: TileKey,
}

#[derive(Debug, Default)]
struct Entries {
    map: HashMap<CacheKey, (u64, Arc<PixelSlab>, bool)>,
    clock: u64,
}

/// Tiles kept for a pan back. Their bytes are counted by the permit inside each slab, so an
/// evicted tile that a host still reads stays charged until it is released.
#[derive(Debug, Default)]
pub struct TileCache {
    entries: Mutex<Entries>,
}

impl TileCache {
    /// The slab and whether something was left out of it.
    pub fn get(&self, key: &CacheKey) -> Option<(Arc<PixelSlab>, bool)> {
        let mut entries = lock(&self.entries);
        entries.clock += 1;
        let now = entries.clock;
        let (used, slab, partial) = entries.map.get_mut(key)?;
        *used = now;
        Some((Arc::clone(slab), *partial))
    }

    pub fn insert(&self, key: CacheKey, slab: Arc<PixelSlab>, partial: bool) {
        let mut entries = lock(&self.entries);
        entries.clock += 1;
        let now = entries.clock;
        let old = entries.map.insert(key, (now, slab, partial));
        drop(entries);
        drop(old);
    }

    /// Drop the tile that was not used for the longest time. `false` when there is none.
    pub fn evict_oldest(&self) -> bool {
        let mut entries = lock(&self.entries);
        let oldest = entries
            .map
            .iter()
            .min_by_key(|(_, (used, _, _))| *used)
            .map(|(key, _)| *key);
        let evicted = oldest.and_then(|key| entries.map.remove(&key));
        drop(entries);
        evicted.is_some()
    }

    /// Drop every tile that `keep` does not want.
    pub fn retain(&self, keep: impl Fn(&CacheKey) -> bool) -> usize {
        let mut entries = lock(&self.entries);
        let gone: Vec<_> = entries
            .map
            .keys()
            .filter(|key| !keep(key))
            .copied()
            .collect();
        let slabs: Vec<_> = gone
            .iter()
            .filter_map(|key| entries.map.remove(key))
            .collect();
        drop(entries);
        slabs.len()
    }

    pub fn len(&self) -> usize {
        lock(&self.entries).map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
