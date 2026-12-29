//! Presentations.
//!
//! The slide keeps its own coordinates inside one group. For a tile only the transform of that
//! group changes, and the paper is exactly as large as the tile, so the preflight of the slide
//! renderer counts the work of the tile and not of the slide.

use super::BlockEdit;
use super::{from_message, trim_bleed, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::text_window::{EditBlock, EditTarget};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use maktab_protocol::web::LocalFormat;
use shara2e7_core::edit::{DeckSession, ElementKind, TextParagraph};
use shara2e7_core::{Deck, Item, Slide, Transform};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Shara2e7Engine {
    deck: Deck,
    format: LocalFormat,
    previous: Option<Deck>,
    size: (f32, f32),
    /// The slide shown last, with its items in one group.
    prepared: Option<(u32, Slide)>,
}

impl Shara2e7Engine {
    fn session(&self) -> Result<DeckSession, MobileError> {
        if self.deck.any_truncated() {
            return Err(MobileError::Unsupported);
        }
        let (session, flattened) = DeckSession::import(&self.deck, |_| {
            Err(std::io::Error::other("unsupported").into())
        })
        .map_err(|_| MobileError::Unsupported)?;
        if flattened {
            return Err(MobileError::Unsupported);
        }
        Ok(session)
    }

    fn write(session: &DeckSession, format: LocalFormat) -> Result<Vec<u8>, MobileError> {
        match format {
            LocalFormat::Odp => shara2e7_core::write::write_odp_bytes(session, None),
            LocalFormat::Pptx => shara2e7_core::write::write_pptx_bytes(session),
            _ => return Err(MobileError::Unsupported),
        }
        .map_err(|e| from_message(&e.to_string()))
    }

    pub(super) fn open(bytes: &[u8], format: LocalFormat) -> Result<Self, MobileError> {
        let deck = shara2e7_core::open(bytes).map_err(|e| from_message(&e.to_string()))?;
        // Every slide of a presentation has the size of the first one.
        let first = deck.slide(0).ok_or(MobileError::Unsupported)?;
        let size = (first.page.width, first.page.height);
        Ok(Self {
            deck,
            format,
            previous: None,
            size,
            prepared: None,
        })
    }
}

impl DocumentEngine for Shara2e7Engine {
    fn editable(&self) -> bool {
        self.format == LocalFormat::Odp && self.session().is_ok()
    }

    fn blocks(&self, first: u32, limit: u32) -> Vec<EditBlock> {
        let Ok(session) = self.session() else {
            return Vec::new();
        };
        session
            .slides()
            .iter()
            .flat_map(|slide| &slide.elements)
            .filter_map(|element| {
                if let ElementKind::Shape { paragraphs, .. } = &element.kind {
                    Some(paragraphs)
                } else {
                    None
                }
            })
            .enumerate()
            .skip(first as usize)
            .take(limit as usize)
            .map(|(i, lines)| {
                EditBlock::paragraph(
                    i as u32,
                    lines
                        .iter()
                        .map(TextParagraph::plain_text)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    lines.first().is_some_and(|p| p.rtl),
                )
            })
            .collect()
    }

    fn block(&self, target: EditTarget) -> Option<EditBlock> {
        let EditTarget::Paragraph { block } = target else {
            return None;
        };
        self.blocks(block, 1).pop()
    }

    fn apply(&mut self, edit: &BlockEdit) -> Result<(), MobileError> {
        let BlockEdit::Paragraph {
            block,
            start,
            end,
            text,
        } = edit
        else {
            return Err(MobileError::Unsupported);
        };
        let mut current = self.blocks(*block, 1).pop().ok_or(MobileError::Stale)?;
        current.text.replace_range(*start..*end, text);
        let mut session = self.session()?;
        let (at, id, old) = session
            .slides()
            .iter()
            .enumerate()
            .flat_map(|(at, slide)| {
                slide.elements.iter().filter_map(move |element| {
                    if let ElementKind::Shape { paragraphs, .. } = &element.kind {
                        Some((at, element.id, paragraphs))
                    } else {
                        None
                    }
                })
            })
            .nth(*block as usize)
            .ok_or(MobileError::Stale)?;
        let new = TextParagraph::reconcile(old, &current.text, 18.0, current.rtl)
            .map_err(|_| MobileError::Unsupported)?;
        session
            .set_shape_paragraphs(at, id, new)
            .map_err(|_| MobileError::Unsupported)?;
        let bytes = Self::write(&session, self.format)?;
        let replaced = shara2e7_core::open(&bytes).map_err(|_| MobileError::Unsupported)?;
        self.previous = Some(std::mem::replace(&mut self.deck, replaced));
        self.prepared = None;
        Ok(())
    }
    fn revert(&mut self) -> Result<(), MobileError> {
        self.deck = self.previous.take().ok_or(MobileError::Internal)?;
        self.prepared = None;
        Ok(())
    }
    fn export(&self) -> Result<Vec<u8>, MobileError> {
        self.export_as(self.format)
    }
    fn export_as(&self, format: LocalFormat) -> Result<Vec<u8>, MobileError> {
        Self::write(&self.session()?, format)
    }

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
