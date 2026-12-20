//! Text addressing shared by the shell's native input surface and the text engines.
//!
//! The browser reports positions in UTF-16 code units. Engines address UTF-8 bytes of
//! one paragraph. A [`TextWindow`] carries a bounded piece of one paragraph with every
//! legal caret stop in both units, so a position is converted by lookup and never by
//! arithmetic on code units. Stops sit on extended grapheme cluster boundaries only.
//!
//! Nothing here is logged: windows, drafts and selections are document content.

use super::patch::Selection;
use super::WebErrorCode;
use alloc::string::String;
use alloc::vec::Vec;

/// Most UTF-8 bytes of paragraph text carried by one window.
pub const MAX_WINDOW_TEXT_BYTES: usize = 16 * 1024;

/// One legal caret stop, as an offset from the start of a window in both units.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Boundary {
    pub utf16: u32,
    pub utf8: u32,
}

/// A selection as the DOM reports it: UTF-16 code units of the input surface.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DomRange {
    pub start: u32,
    pub end: u32,
    /// The focus is at `start` and the anchor at `end`.
    pub backward: bool,
}

/// What a window of text belongs to.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Target {
    /// A body paragraph, by block index.
    Body { block: u32 },
    /// A paragraph inside a table cell. It is never addressed as a body offset.
    Cell {
        block: u32,
        row: u32,
        col: u32,
        paragraph: u32,
    },
}

impl Target {
    /// Block the target lives in.
    pub const fn block(self) -> u32 {
        match self {
            Self::Body { block } | Self::Cell { block, .. } => block,
        }
    }

    /// Only body paragraphs take edits. Everything else is read in reading mode.
    pub const fn is_editable(self) -> bool {
        matches!(self, Self::Body { .. })
    }
}

/// A bounded piece of one paragraph at one revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextWindow {
    pub target: Target,
    pub rev: u32,
    /// UTF-8 byte offset of the window inside its paragraph.
    pub start_byte: u32,
    pub text: String,
    /// Every caret stop of `text`, from the origin to the terminal stop, ascending.
    pub stops: Vec<Boundary>,
    pub selection: Selection,
}

impl TextWindow {
    /// Check that the stops describe `text`: they start at the origin, end at its
    /// length in both units, ascend strictly and never fall inside a character.
    pub fn validate(&self) -> Result<(), WebErrorCode> {
        if self.text.len() > MAX_WINDOW_TEXT_BYTES {
            return Err(WebErrorCode::Limit);
        }
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return Err(WebErrorCode::BadFrame);
        };
        if (first.utf16, first.utf8) != (0, 0) || last.utf8 as usize != self.text.len() {
            return Err(WebErrorCode::BadFrame);
        }
        let mut previous = *first;
        for stop in &self.stops[1..] {
            let (from, to) = (previous.utf8 as usize, stop.utf8 as usize);
            if to <= from || !self.text.is_char_boundary(to) {
                return Err(WebErrorCode::BadFrame);
            }
            let units: usize = self.text[from..to].chars().map(char::len_utf16).sum();
            if stop.utf16 as usize != previous.utf16 as usize + units {
                return Err(WebErrorCode::BadFrame);
            }
            previous = *stop;
        }
        Ok(())
    }
}

/// One native composition. The window is frozen when the composition starts and the
/// draft is kept outside the worker, so a worker restart cannot lose it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Composition {
    pub id: u32,
    pub base: TextWindow,
    pub draft: String,
}
