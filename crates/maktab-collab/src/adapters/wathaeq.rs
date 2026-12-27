//! Occurrence IDs survive page reorder. PDF page numbers are never anchors.
use super::Block;
use std::collections::BTreeSet;
pub type PageSlotId = u128;
pub type Rect = [f32; 4];
#[derive(Clone, Copy)]
pub struct Page {
    pub slot: PageSlotId,
    pub source: u32,
    pub crop: Rect,
    pub turns: u8,
}
pub struct Anchor {
    pub slot: PageSlotId,
    pub annotation: Option<u128>,
    pub bounds: Rect,
    crop: Rect,
}
#[derive(Default)]
pub struct Pages {
    pages: Vec<Page>,
    used: BTreeSet<PageSlotId>,
}
fn valid([l, t, r, b]: Rect) -> bool {
    [l, t, r, b].iter().all(|v| v.is_finite()) && l < r && t < b
}
fn rotate(mut rect: Rect, turns: u8) -> Rect {
    for _ in 0..turns % 4 {
        let [l, t, r, b] = rect;
        rect = [1. - b, l, 1. - t, r];
    }
    rect
}
impl Pages {
    pub fn insert(&mut self, page: Page) -> Result<(), Block> {
        if !valid(page.crop) || !self.used.insert(page.slot) {
            return Err(Block::Invalid);
        }
        self.pages.push(page);
        Ok(())
    }
    fn index(&self, id: PageSlotId) -> Result<usize, Block> {
        self.pages
            .iter()
            .position(|p| p.slot == id)
            .ok_or(Block::Orphaned)
    }
    pub fn copy(&mut self, from: PageSlotId, new: PageSlotId) -> Result<(), Block> {
        let page = self.pages[self.index(from)?];
        self.insert(Page { slot: new, ..page })
    }
    pub fn remove(&mut self, id: PageSlotId) -> Result<(), Block> {
        let i = self.index(id)?;
        self.pages.remove(i);
        Ok(())
    }
    pub fn move_to(&mut self, id: PageSlotId, to: usize) -> Result<(), Block> {
        if to >= self.pages.len() {
            return Err(Block::Invalid);
        }
        let i = self.index(id)?;
        let page = self.pages.remove(i);
        self.pages.insert(to, page);
        Ok(())
    }
    pub fn transform(&mut self, id: PageSlotId, crop: Rect, turns: u8) -> Result<(), Block> {
        if !valid(crop) {
            return Err(Block::Invalid);
        }
        let i = self.index(id)?;
        self.pages[i].crop = crop;
        self.pages[i].turns = turns % 4;
        Ok(())
    }
    /// Use the full rotated page bounds in logical window units, including zoom and scroll.
    pub fn capture(
        &self,
        index: usize,
        page_box: Rect,
        selection: Rect,
        annotation: Option<u128>,
    ) -> Result<Anchor, Block> {
        let page = self.pages.get(index).ok_or(Block::Orphaned)?;
        if !valid(page_box) || !valid(selection) {
            return Err(Block::Invalid);
        }
        let [x, y, u, v] = page_box;
        let [l, t, r, b] = selection;
        let norm = [
            (l - x) / (u - x),
            (t - y) / (v - y),
            (r - x) / (u - x),
            (b - y) / (v - y),
        ];
        if !norm.iter().all(|n| (0.0..=1.).contains(n)) {
            return Err(Block::Invalid);
        }
        tracing::info!(name:"pdf.anchor",engine="wathaeq",outcome="ok");
        Ok(Anchor {
            slot: page.slot,
            annotation,
            bounds: rotate(norm, 4 - page.turns % 4),
            crop: page.crop,
        })
    }
    /// Return rotated normalized bounds, clipped to the current crop. None means hidden.
    pub fn project(&self, a: &Anchor) -> Result<Option<(usize, Rect)>, Block> {
        let index = self.index(a.slot)?;
        let p = self.pages[index];
        let [x, y, u, v] = a.crop;
        let [l, t, r, b] = p.crop;
        let [i, j, k, m] = a.bounds;
        let rect = [
            ((x + i * (u - x) - l) / (r - l)).max(0.),
            ((y + j * (v - y) - t) / (b - t)).max(0.),
            ((x + k * (u - x) - l) / (r - l)).min(1.),
            ((y + m * (v - y) - t) / (b - t)).min(1.),
        ];
        Ok(valid(rect).then(|| (index, rotate(rect, p.turns))))
    }
}
/// Check the visible intersection before allocating an RGBA tile.
pub fn tile_bytes(tile: Rect, visible: Rect, remaining: usize) -> Result<usize, Block> {
    let [x, y, u, v] = tile;
    let [l, t, r, b] = visible;
    if !valid(tile)
        || !valid(visible)
        || x < l
        || y < t
        || u > r
        || v > b
        || u - x > 1024.
        || v - y > 1024.
    {
        return Err(Block::Invalid);
    }
    let size = (u - x).ceil() as usize * (v - y).ceil() as usize * 4;
    if size > remaining {
        return Err(Block::Unsupported);
    }
    Ok(size)
}
