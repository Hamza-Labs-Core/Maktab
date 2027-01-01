//! Presentations.
//!
//! The slide keeps its own coordinates inside one group. For a tile only the transform of that
//! group changes, and the paper is exactly as large as the tile, so the preflight of the slide
//! renderer counts the work of the tile and not of the slide.

use super::BlockEdit;
use super::{from_message, trim_bleed, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::studio::{clipped, ObjectKind, SlideObject, StudioCommand};
use crate::text_window::{EditBlock, EditTarget};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use maktab_protocol::web::LocalFormat;
use shara2e7_core::diagram::SmartArt;
use shara2e7_core::edit::{DeckSession, ElementKind, TextParagraph};
use shara2e7_core::{Box2, Deck, Item, Slide, Transform};
use std::cell::OnceCell;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

/// Longest text that names an object, in bytes.
const MAX_LABEL: usize = 160;

pub(super) struct Shara2e7Engine {
    deck: Deck,
    format: LocalFormat,
    /// Made with the first change, because it takes as long as opening the file.
    live: Option<DeckSession>,
    /// Whether all of the opened file becomes objects that can be changed. Asked once, because
    /// the answer takes as long as opening the file.
    whole: OnceCell<bool>,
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

    /// `false` when a change would make pictures of slides, or lose a part of them. Such a
    /// presentation is only shown.
    fn changeable(&self) -> bool {
        self.live.is_some() || *self.whole.get_or_init(|| self.session().is_ok())
    }

    /// Look at the deck as it can be changed.
    fn read<T>(&self, look: impl FnOnce(&DeckSession) -> T) -> Result<T, MobileError> {
        match &self.live {
            Some(session) => Ok(look(session)),
            None => Ok(look(&self.session()?)),
        }
    }

    /// Do `change` and show what came of it. `false` when it changed nothing. A change that
    /// cannot be shown is taken back.
    fn change(
        &mut self,
        change: impl FnOnce(&mut DeckSession) -> Result<(), MobileError>,
    ) -> Result<bool, MobileError> {
        if self.live.is_none() {
            let session = self.session()?;
            // A deck that cannot be saved must not be changed at all.
            Self::write(&session, self.format)?;
            self.live = Some(session);
        }
        let session = self.live.as_mut().ok_or(MobileError::Internal)?;
        let before = session.revision();
        change(session)?;
        if session.revision() == before {
            return Ok(false);
        }
        match session.to_deck() {
            Ok(deck) => {
                self.deck = deck;
                self.prepared = None;
                Ok(true)
            }
            Err(error) => {
                session.undo();
                Err(from_message(&error.to_string()))
            }
        }
    }

    fn step(&mut self, again: bool) -> Result<(), MobileError> {
        let session = self.live.as_mut().ok_or(MobileError::Internal)?;
        let done = if again {
            session.redo()
        } else {
            session.undo()
        };
        if !done {
            return Err(MobileError::Internal);
        }
        self.deck = session.to_deck().map_err(|_| MobileError::Internal)?;
        self.prepared = None;
        Ok(())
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
            live: None,
            whole: OnceCell::new(),
            size,
            prepared: None,
        })
    }
}

fn text_of(lines: &[TextParagraph]) -> String {
    let lines: Vec<_> = lines.iter().map(TextParagraph::plain_text).collect();
    lines.join("\n")
}

/// The labels of a diagram. They are no paragraphs of the slide and have no number there.
fn labels_of(art: &SmartArt) -> String {
    let labels: Vec<_> = art.nodes().iter().map(|node| node.text.as_str()).collect();
    labels.join("\n")
}

impl DocumentEngine for Shara2e7Engine {
    fn editable(&self) -> bool {
        self.format == LocalFormat::Odp && self.changeable()
    }

    fn blocks(&self, first: u32, limit: u32) -> Vec<EditBlock> {
        self.read(|session| {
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
                        text_of(lines),
                        lines.first().is_some_and(|p| p.rtl),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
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
        let format = self.format;
        self.change(|session| {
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
            if let Err(error) = Self::write(session, format) {
                session.undo();
                return Err(error);
            }
            Ok(())
        })?;
        Ok(())
    }

    fn has_studio(&self) -> bool {
        matches!(self.format, LocalFormat::Pptx | LocalFormat::Odp) && self.changeable()
    }

    fn run(&mut self, command: &StudioCommand) -> Result<bool, MobileError> {
        let command = command.clone();
        self.change(|session| match command {
            StudioCommand::MoveSlide { from, to } => session
                .move_slide(from as usize, to as usize)
                .map_err(|e| from_message(&e.to_string())),
            StudioCommand::DuplicateSlide { slide } => session
                .duplicate_slide(slide as usize)
                .map(|_| ())
                .map_err(|e| from_message(&e.to_string())),
            StudioCommand::DeleteSlide { slide } => session
                .delete_slide(slide as usize)
                .map_err(|e| from_message(&e.to_string())),
            StudioCommand::PlaceObject {
                slide,
                object,
                x,
                y,
                width,
                height,
            } => {
                let at = slide as usize;
                let shown = session.slides().get(at).ok_or(MobileError::Stale)?;
                let element = shown.elements.get(object as usize);
                let id = element.ok_or(MobileError::Stale)?.id;
                session
                    .fit_elements(at, &[id], Box2::new(x, y, width, height))
                    .map_err(|e| from_message(&e.to_string()))
            }
            _ => Err(MobileError::Unsupported),
        })
    }

    fn undo(&mut self) -> Result<(), MobileError> {
        self.step(false)
    }

    fn redo(&mut self) -> Result<(), MobileError> {
        self.step(true)
    }

    fn slide_objects(&self, slide: u32) -> Result<Vec<SlideObject>, MobileError> {
        self.read(|session| {
            let shown = session.slides().get(slide as usize)?;
            let objects = shown.elements.iter().enumerate();
            let objects = objects.filter(|(_, element)| !element.kind.is_hidden());
            Some(
                objects
                    .map(|(at, element)| {
                        let (kind, text) = match &element.kind {
                            ElementKind::Shape { paragraphs, .. } => {
                                (ObjectKind::Shape, text_of(paragraphs))
                            }
                            ElementKind::Table { .. } => (ObjectKind::Table, String::new()),
                            ElementKind::Image { alt, .. } => (ObjectKind::Picture, alt.clone()),
                            ElementKind::Chart(_) => (ObjectKind::Chart, String::new()),
                            ElementKind::SmartArt(art) => (ObjectKind::Other, labels_of(art)),
                            ElementKind::Kept { name, .. } => (ObjectKind::Other, name.clone()),
                        };
                        SlideObject {
                            object: at as u32,
                            kind,
                            text: clipped(text.trim(), MAX_LABEL),
                            x: element.bounds.x,
                            y: element.bounds.y,
                            width: element.bounds.w,
                            height: element.bounds.h,
                        }
                    })
                    .collect(),
            )
        })?
        .ok_or(MobileError::Stale)
    }

    fn slide_blocks(&self, slide: u32) -> Option<Range<u32>> {
        self.read(|session| {
            let slides = session.slides();
            let before = |slide: usize| {
                let elements = slides.iter().take(slide).flat_map(|slide| &slide.elements);
                let texts = elements.filter(|e| matches!(e.kind, ElementKind::Shape { .. }));
                texts.count() as u32
            };
            let slide = slide as usize;
            (slide < slides.len()).then(|| before(slide)..before(slide + 1))
        })
        .ok()
        .flatten()
    }

    fn export(&self) -> Result<Vec<u8>, MobileError> {
        self.export_as(self.format)
    }
    fn export_as(&self, format: LocalFormat) -> Result<Vec<u8>, MobileError> {
        self.read(|session| Self::write(session, format))?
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
