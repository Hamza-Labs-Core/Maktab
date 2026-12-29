//! Presentations.
//!
//! The slide keeps its own coordinates inside one group. For a tile only the transform of that
//! group changes, and the paper is exactly as large as the tile, so the preflight of the slide
//! renderer counts the work of the tile and not of the slide.

use super::{from_message, trim_bleed, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use shara2e7_core::{Deck, Item, Slide, Transform};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Shara2e7Engine {
    deck: Deck,
    size: (f32, f32),
    /// The slide shown last, with its items in one group.
    prepared: Option<(u32, Slide)>,
}

impl Shara2e7Engine {
    pub(super) fn open(bytes: &[u8]) -> Result<Self, MobileError> {
        let deck = shara2e7_core::open(bytes).map_err(|e| from_message(&e.to_string()))?;
        // Every slide of a presentation has the size of the first one.
        let first = deck.slide(0).ok_or(MobileError::Unsupported)?;
        let size = (first.page.width, first.page.height);
        Ok(Self {
            deck,
            size,
            prepared: None,
        })
    }
}

impl DocumentEngine for Shara2e7Engine {
    fn surfaces(&self) -> Vec<Surface> {
        let slide = Surface::page(
            f64::from(self.size.0),
            f64::from(self.size.1),
            Rounding::Nearest,
            false,
        );
        vec![slide; self.deck.len()]
    }

    fn truncated(&self) -> bool {
        self.deck.any_truncated()
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        if self.prepared.as_ref().map(|(at, _)| *at) != Some(surface) {
            self.prepared = None;
            let slide = self
                .deck
                .slide(surface as usize)
                .ok_or(MobileError::Stale)?;
            let mut slide = Slide::clone(&slide);
            let items = std::mem::take(&mut slide.page.items);
            slide.page.items = vec![Item::Group {
                opacity: 1.0,
                transform: Transform::identity(),
                clip: None,
                items,
            }];
            self.prepared = Some((surface, slide));
        }
        let Some((_, slide)) = &mut self.prepared else {
            return Err(MobileError::Internal);
        };
        let scale = scale_of(zoom_milli);
        let bled = rect.with_bleed(size);
        // The renderer scales a page to its long edge: with a page of as many units as pixels
        // that is exactly 1.
        slide.page.width = bled.width as f32;
        slide.page.height = bled.height as f32;
        if let Some(Item::Group { transform, .. }) = slide.page.items.first_mut() {
            *transform =
                Transform::from_row(scale, 0.0, 0.0, scale, -(bled.x as f32), -(bled.y as f32));
        }
        let drawn =
            shara2e7_render::render_cancellable(slide, bled.width.max(bled.height), &|| {
                cancel.load(Ordering::Relaxed)
            })
            .map_err(|e| from_message(&e.to_string()))?;
        trim_bleed(
            drawn.data(),
            (drawn.width(), drawn.height()),
            bled,
            rect,
            slide.truncated || slide.skipped_object,
        )
    }

    fn trim(&mut self) {
        self.prepared = None;
        self.deck.reset_font_cache();
    }
}
