//! One bounded region renderer for each of the five engines.
//!
//! An adapter lives on the worker thread of its session and never leaves it, so engines that
//! are not thread safe need no lock. It draws only the tile it is asked for, with two pixels
//! of bleed that are trimmed, and never a whole page to cut a piece from.

mod jadawel;
mod nosos;
mod rosoom;
mod shara2e7;
mod wathaeq;

pub(crate) use wathaeq::mobile_limits as pdf_limits;

use crate::demo::EngineKind;
use crate::error::MobileError;
use crate::pixels::BYTES_PER_PIXEL;
use crate::studio::{FieldIssue, FormInfo, LayerInfo, SlideObject, StudioCommand, TextLook};
use crate::text_window::{EditBlock, EditTarget};
use crate::tiles::{PixelRect, Surface};
use std::ops::Range;
use std::sync::atomic::AtomicBool;

/// Premultiplied RGBA8 rows of one tile, without padding.
#[derive(Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Something was left out to stay inside a limit.
    pub partial: bool,
}

/// A change of one paragraph or one cell, with offsets already checked against its text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum BlockEdit {
    /// Replace UTF-8 bytes `start..end` of a paragraph.
    Paragraph {
        block: u32,
        start: usize,
        end: usize,
        text: String,
    },
    /// Type into a cell, as somebody at the keyboard would.
    Cell {
        sheet: u32,
        row: u32,
        col: u32,
        text: String,
    },
}

/// What a session needs of an engine.
pub(crate) trait DocumentEngine {
    /// Every surface known so far.
    fn surfaces(&self) -> Vec<Surface>;

    /// Whether [`Self::surfaces`] is the whole document.
    fn complete(&self) -> bool {
        true
    }

    /// A reader must be told: the engine did not read all of the file.
    fn truncated(&self) -> bool {
        false
    }

    /// Do a piece of the work that is left while nothing else is asked for. `true` when the
    /// surfaces changed.
    fn advance(&mut self) -> Result<bool, MobileError> {
        Ok(false)
    }

    /// Draw `rect` of a surface whose whole picture has `size` pixels.
    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError>;

    /// Drop everything that can be made again.
    fn trim(&mut self) {}

    fn editable(&self) -> bool {
        false
    }

    /// Paragraphs or filled cells from `first` on.
    fn blocks(&self, _first: u32, _limit: u32) -> Vec<EditBlock> {
        Vec::new()
    }

    fn block(&self, _target: EditTarget) -> Option<EditBlock> {
        None
    }

    fn apply(&mut self, _edit: &BlockEdit) -> Result<(), MobileError> {
        Err(MobileError::Unsupported)
    }

    /// Whether there are [`StudioCommand`]s for this document.
    fn has_studio(&self) -> bool {
        false
    }

    /// Do `command` as one step of undo. `false` when it changes nothing.
    fn run(&mut self, _command: &StudioCommand) -> Result<bool, MobileError> {
        Err(MobileError::Unsupported)
    }

    /// Take the last [`Self::apply`] or [`Self::run`] back.
    fn undo(&mut self) -> Result<(), MobileError> {
        Err(MobileError::Internal)
    }

    /// Do again what [`Self::undo`] took back last.
    fn redo(&mut self) -> Result<(), MobileError> {
        Err(MobileError::Internal)
    }

    fn text_look(&self, _block: u32, _start: u32, _end: u32) -> Result<TextLook, MobileError> {
        Err(MobileError::Unsupported)
    }

    fn slide_objects(&self, _slide: u32) -> Result<Vec<SlideObject>, MobileError> {
        Err(MobileError::Unsupported)
    }

    /// The numbers of the paragraphs on a slide, among those of the whole document.
    fn slide_blocks(&self, _slide: u32) -> Option<Range<u32>> {
        None
    }

    fn layers(&self, _page: u32) -> Result<Vec<LayerInfo>, MobileError> {
        Err(MobileError::Unsupported)
    }

    fn form(&self) -> Result<FormInfo, MobileError> {
        Err(MobileError::Unsupported)
    }

    /// What keeps a field from taking `text`, if anything does.
    fn check_field(&self, _field: u32, _text: &str) -> Result<Option<FieldIssue>, MobileError> {
        Err(MobileError::Unsupported)
    }

    /// The document with its edits, in its own format.
    fn export(&self) -> Result<Vec<u8>, MobileError> {
        Err(MobileError::Unsupported)
    }

    fn export_as(
        &self,
        _format: maktab_protocol::web::LocalFormat,
    ) -> Result<Vec<u8>, MobileError> {
        Err(MobileError::Unsupported)
    }

    /// The bytes that were opened, where the engine keeps them.
    fn original(&self) -> Option<&[u8]> {
        None
    }
}

pub(crate) fn open(
    kind: EngineKind,
    format: maktab_protocol::web::LocalFormat,
    bytes: Vec<u8>,
) -> Result<Box<dyn DocumentEngine>, MobileError> {
    crate::fonts::ensure(kind);
    Ok(match kind {
        EngineKind::Wathaeq => Box::new(wathaeq::WathaeqEngine::open(bytes)?),
        EngineKind::Nosos => Box::new(nosos::NososEngine::open(&bytes, format)?),
        EngineKind::Jadawel => Box::new(jadawel::JadawelEngine::open(&bytes, format)?),
        EngineKind::Shara2e7 => Box::new(shara2e7::Shara2e7Engine::open(&bytes, format)?),
        EngineKind::Rosoom => Box::new(rosoom::RosoomEngine::open(&bytes, format)?),
    })
}

/// Cut the bleed off a drawn region.
fn trim_bleed(
    drawn: &[u8],
    drawn_size: (u32, u32),
    bled: PixelRect,
    rect: PixelRect,
    partial: bool,
) -> Result<Raster, MobileError> {
    if drawn_size != (bled.width, bled.height) {
        return Err(MobileError::Internal);
    }
    let stride = bled.width as usize * BYTES_PER_PIXEL;
    let row = rect.width as usize * BYTES_PER_PIXEL;
    let left = (rect.x - bled.x) as usize * BYTES_PER_PIXEL;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(row * rect.height as usize)
        .map_err(|_| MobileError::BudgetExceeded)?;
    for line in drawn
        .chunks_exact(stride)
        .skip((rect.y - bled.y) as usize)
        .take(rect.height as usize)
    {
        rgba.extend_from_slice(&line[left..left + row]);
    }
    Ok(Raster {
        width: rect.width,
        height: rect.height,
        rgba,
        partial,
    })
}

/// The length that an engine which rounds `length * scale` up turns into exactly `pixels`.
/// `rest` is what is left of the page from the start of the region: at the edge of the page it
/// is used as it is, so the last pixel is covered as in a picture of the whole page.
fn extent_for(rest: f32, scale: f32, pixels: u32) -> f32 {
    if (rest * scale).ceil() as u32 == pixels {
        return rest;
    }
    (pixels as f32 - 0.25) / scale
}

/// The failure behind the text of an engine error. The text itself goes no further.
fn from_message(message: &str) -> MobileError {
    let message = message.to_ascii_lowercase();
    let says = |word: &str| message.contains(word);
    if says("cancel") {
        MobileError::Cancelled
    } else if says("limit") || says("budget") || says("too large") || says("too many") {
        MobileError::BudgetExceeded
    } else if says("password") || says("encrypted") {
        MobileError::KeyLocked
    } else {
        MobileError::Unsupported
    }
}

#[test]
fn text_and_grid_keep_their_container() {
    use maktab_protocol::web::LocalFormat;
    for (kind, format, input) in [
        (
            EngineKind::Nosos,
            LocalFormat::PlainText,
            &b"hello world"[..],
        ),
        (EngineKind::Jadawel, LocalFormat::Tsv, b"x\ty\n3\t4"),
    ] {
        let engine = open(kind, format, input.to_vec()).unwrap();
        assert!(engine.editable());
        let saved = engine.export().unwrap();
        assert!(!saved.starts_with(b"PK"));
        assert!(saved.windows(1).any(|byte| byte == &input[0..1]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_gets_exactly_its_pixels_at_every_scale() {
        for scale in [0.05f32, 0.3, 0.75, 1.0, 1.333, 2.0, 2.625, 7.9] {
            for pixels in [1u32, 2, 255, 256, 260, 512, 516] {
                let length = extent_for(1.0e6, scale, pixels);
                assert_eq!((length * scale).ceil() as u32, pixels, "{scale} {pixels}");
            }
        }
        assert_eq!(extent_for(10.4, 1.0, 11), 10.4);
    }

    #[test]
    fn trimming_keeps_only_the_inside() {
        let bled = PixelRect {
            x: 0,
            y: 2,
            width: 4,
            height: 4,
        };
        let rect = PixelRect {
            x: 0,
            y: 4,
            width: 2,
            height: 2,
        };
        let drawn: Vec<u8> = (0..16u8).flat_map(|pixel| [pixel; 4]).collect();
        let tile = trim_bleed(&drawn, (4, 4), bled, rect, false).unwrap();
        let pixels: Vec<u8> = tile.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
        assert_eq!(pixels, [8, 9, 12, 13]);
        assert!(trim_bleed(&drawn, (4, 3), bled, rect, false).is_err());
    }

    #[test]
    fn engine_messages_become_codes() {
        assert_eq!(from_message("Cancelled"), MobileError::Cancelled);
        assert_eq!(
            from_message("render work limit"),
            MobileError::BudgetExceeded
        );
        assert_eq!(from_message("invalid page"), MobileError::Unsupported);
    }
}
