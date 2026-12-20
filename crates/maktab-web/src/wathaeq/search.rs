//! In-memory PDF search controller and rotated glyph highlight geometry projector.
//!
//! Sensitive query strings stay strictly in memory (never logged, never persisted).
//! Highlight rectangles project normalized source `SlotRect`s through the page's exact
//! effective rotation so rotated Arabic matches align with the original glyph boxes.

use maktab_protocol::web::pdf::{
    PageSlotId, PdfSearchMatch, PdfSearchQuery, PdfSearchResults, MAX_SEARCH_MATCHES,
};

/// Percentage-based CSS overlay rectangle over the active page viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightBox {
    pub left_pct: f64,
    pub top_pct: f64,
    pub width_pct: f64,
    pub height_pct: f64,
    pub active: bool,
}

/// Main-thread search state for the active PDF session.
#[derive(Clone, Debug, Default)]
pub struct WathaeqSearchState {
    pub query: String,
    pub results: PdfSearchResults,
    pub active_index: usize,
    pub is_composing: bool,
}

impl WathaeqSearchState {
    pub fn clear(&mut self) {
        self.query.clear();
        self.results = PdfSearchResults::default();
        self.active_index = 0;
        self.is_composing = false;
    }

    pub fn build_query(&self) -> Option<PdfSearchQuery> {
        let trimmed = self.query.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(PdfSearchQuery {
            query: trimmed.to_owned(),
            max_matches: MAX_SEARCH_MATCHES,
            ignore_diacritics: true,
        })
    }

    pub fn on_results(&mut self, results: PdfSearchResults) {
        self.results = results;
        self.active_index = 0;
    }

    pub fn current_match(&self) -> Option<&PdfSearchMatch> {
        self.results.matches.get(self.active_index)
    }

    pub fn next_match(&mut self) -> Option<&PdfSearchMatch> {
        let len = self.results.matches.len();
        if len == 0 {
            return None;
        }
        self.active_index = (self.active_index + 1) % len;
        self.results.matches.get(self.active_index)
    }

    pub fn prev_match(&mut self) -> Option<&PdfSearchMatch> {
        let len = self.results.matches.len();
        if len == 0 {
            return None;
        }
        self.active_index = (self.active_index + len - 1) % len;
        self.results.matches.get(self.active_index)
    }

    /// Project all search match highlight boxes belonging to `slot` through
    /// `effective_rotation` (`0`, `90`, `180`, `270`).
    pub fn highlights_for_slot(
        &self,
        slot: PageSlotId,
        effective_rotation: u16,
    ) -> Vec<HighlightBox> {
        let mut out = Vec::new();
        for (idx, m) in self.results.matches.iter().enumerate() {
            if m.slot != slot {
                continue;
            }
            let active = idx == self.active_index;
            for rect in &m.rects {
                let (x0, y0, x1, y1) = rect.rotated_unit(effective_rotation);
                out.push(HighlightBox {
                    left_pct: (x0 * 100.0).clamp(0.0, 100.0),
                    top_pct: (y0 * 100.0).clamp(0.0, 100.0),
                    width_pct: ((x1 - x0) * 100.0).clamp(0.5, 100.0),
                    height_pct: ((y1 - y0) * 100.0).clamp(0.5, 100.0),
                    active,
                });
            }
        }
        out
    }
}
