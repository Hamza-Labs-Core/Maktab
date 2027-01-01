//! The caret and the selection of a page of text, as the engine knows them.
//!
//! The engine draws the text, so only the engine knows where a letter is. The shell
//! says what a person did, such as a click or an arrow key, and gets back where the
//! caret is then, what is selected, and where to draw both.
//!
//! Text is in the body of the document or in one cell of a table. A [`TextPoint`] counts
//! blocks of the body, or the paragraphs of the cell when a [`CellAt`] comes with it.

use super::frame::{read_rect, write_rect, Caret, FormatPatch, Point, Reader, Writer};
use super::patch::{Selection, TextPoint};
use super::text::MAX_WINDOW_TEXT_BYTES;
use super::WebErrorCode;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// Most rectangles of a selection sent at once. The view holds fewer lines.
pub const MAX_SELECTION_RECTS: usize = 4096;

/// A cell of a table: the block of the body the table is, and the cell in it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CellAt {
    pub block: u32,
    pub row: u32,
    pub col: u32,
}

impl CellAt {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.block);
        w.u32(self.row);
        w.u32(self.col);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            block: r.u32()?,
            row: r.u32()?,
            col: r.u32()?,
        })
    }
}

/// How much a press of the pointer takes: a double click a word, a third one the
/// paragraph.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Unit {
    #[default]
    Letter,
    Word,
    Paragraph,
}

/// Where a key brings the caret. Left and right are sides of the page, whatever way
/// the text runs. Back and on go with the text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    WordBack,
    WordOn,
    Up,
    Down,
    PageUp,
    PageDown,
    LineStart,
    LineEnd,
    LineLeft,
    LineRight,
    Start,
    End,
    NextCell,
    PreviousCell,
}

const MOTIONS: [Motion; 18] = [
    Motion::Left,
    Motion::Right,
    Motion::WordLeft,
    Motion::WordRight,
    Motion::WordBack,
    Motion::WordOn,
    Motion::Up,
    Motion::Down,
    Motion::PageUp,
    Motion::PageDown,
    Motion::LineStart,
    Motion::LineEnd,
    Motion::LineLeft,
    Motion::LineRight,
    Motion::Start,
    Motion::End,
    Motion::NextCell,
    Motion::PreviousCell,
];

/// What goes on from one key to the next. Any other key and a press start anew.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Trail {
    /// The column that up and down keep, from the left of the page.
    pub column: Option<i32>,
    /// Whether the left arrow goes down, so that one arrow gets through paragraphs of
    /// both directions.
    pub left_down: Option<bool>,
}

/// What is asked about the caret.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CaretAsk {
    /// Where this selection is. It also ends the picture of an unfinished word.
    Show(Selection),
    /// What a press at a point selects. With `base`, the selection grows from there.
    Hit {
        point: Point,
        unit: Unit,
        base: Option<Selection>,
    },
    /// Where a key brings the caret. With `extend`, the selection grows to there.
    Move {
        selection: Selection,
        motion: Motion,
        extend: bool,
        trail: Trail,
        /// Height of the view, for keys that go by pages.
        page: u32,
    },
    /// Select everything.
    All,
    /// Draw the unfinished word of an input method in place of the selection, with the
    /// caret `caret` bytes into it. The document does not change.
    Compose {
        selection: Selection,
        text: String,
        caret: u32,
    },
    /// The selected text, for the clipboard.
    Copy(Selection),
    /// Where the edit is that was just taken back or done again, or that was just made
    /// beside a [`marks::OBJECT`](super::frame::marks::OBJECT) or a
    /// [`marks::FIELD`](super::frame::marks::FIELD), where only the engine knows what
    /// became of it. The point is where the caret was: it stays there when that is where
    /// the look of the text changed.
    Changed(TextPoint),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaretRequest {
    pub cell: Option<CellAt>,
    /// The part of the document, from top to bottom, that the shell draws a selection in.
    pub band: [i32; 2],
    pub ask: CaretAsk,
}

/// The caret with the selection it is the end of.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaretView {
    pub cell: Option<CellAt>,
    /// The caret and its paragraph. Its point is where the selection ends.
    pub caret: Caret,
    /// Where the selection starts. The same point as the caret's without one.
    pub anchor: TextPoint,
    pub trail: Trail,
    /// [`marks`](super::frame::marks) that all of the selected text has. `MARKER` is there
    /// when any of the selected paragraphs is a list item.
    pub marks: u8,
    /// Left, top, width and height of what is selected inside the band.
    pub rects: Vec<[i32; 4]>,
    /// How the selected paragraphs are set. Nothing where they cannot be set from here,
    /// such as around a whole table.
    pub look: Option<ParagraphLook>,
}

/// Set in the byte of the marks when a [`ParagraphLook`] comes at the end. Not one of
/// [`marks`](super::frame::marks): a view without a look is written as it always was.
const HAS_LOOK: u8 = 1 << 7;

/// One thing a paragraph can be set to. The number is the one on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ParagraphFormat {
    /// Plain text, no heading.
    Normal,
    Heading1,
    Heading2,
    Heading3,
    /// To the side where its lines start, whatever way the text runs.
    AlignStart,
    AlignCenter,
    AlignEnd,
    Justify,
    Ltr,
    Rtl,
    Bullets,
    Numbers,
    /// Out of its list.
    NoList,
}

impl ParagraphFormat {
    pub const ALL: [Self; 13] = [
        Self::Normal,
        Self::Heading1,
        Self::Heading2,
        Self::Heading3,
        Self::AlignStart,
        Self::AlignCenter,
        Self::AlignEnd,
        Self::Justify,
        Self::Ltr,
        Self::Rtl,
        Self::Bullets,
        Self::Numbers,
        Self::NoList,
    ];

    /// Its bit in a [`ParagraphLook`]. Being in no list has none.
    pub const fn bit(self) -> u16 {
        match self {
            Self::NoList => 0,
            one => 1 << one as u8,
        }
    }
}

/// What the selected paragraphs are set to, as [`ParagraphFormat::bit`]s. What only some
/// of them have is in `any` and not in `all`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ParagraphLook {
    pub any: u16,
    pub all: u16,
}

impl ParagraphLook {
    const BITS: u16 = (1 << ParagraphFormat::NoList as u8) - 1;

    /// Whether the paragraphs have it. `None` when only some do.
    pub const fn has(self, format: ParagraphFormat) -> Option<bool> {
        let bit = format.bit();
        if self.all & bit != 0 {
            Some(true)
        } else if self.any & bit != 0 {
            None
        } else {
            Some(false)
        }
    }
}

/// What happens to a stretch of text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpanChange {
    /// Put this text in its place. Line endings start paragraphs.
    Replace(String),
    Format(FormatPatch),
    /// Take away all formatting of characters.
    Clear,
    /// The next part of a text too long for one edit. It goes in where the part before it
    /// ended, and both are one step to undo.
    More(String),
    /// Every list item a level deeper, or with `false` a level back, as far as it goes.
    Shift(bool),
    /// Set every paragraph of the stretch. One the stretch ends before the text of is not
    /// meant.
    Paragraph(ParagraphFormat),
}

/// One change of a stretch of text, also over several paragraphs: one step to undo.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpanEdit {
    /// Block and byte where it starts, and where it ends.
    pub from: (u32, u32),
    pub to: (u32, u32),
    pub change: SpanChange,
}

impl SpanEdit {
    pub(crate) fn write(&self, w: &mut Writer) {
        for (block, byte) in [self.from, self.to] {
            w.u32(block);
            w.u32(byte);
        }
        match &self.change {
            SpanChange::Replace(text) => {
                w.u8(1);
                w.str(text);
            }
            SpanChange::Format(patch) => {
                w.u8(2);
                patch.write(w);
            }
            SpanChange::Clear => w.u8(3),
            SpanChange::More(text) => {
                w.u8(4);
                w.str(text);
            }
            SpanChange::Shift(deeper) => {
                w.u8(5);
                w.bool(*deeper);
            }
            SpanChange::Paragraph(format) => {
                w.u8(6);
                w.u8(*format as u8);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>, max: usize) -> Result<Self, WebErrorCode> {
        let from = (r.u32()?, r.u32()?);
        let to = (r.u32()?, r.u32()?);
        let change = match r.u8()? {
            1 => SpanChange::Replace(r.string(max)?),
            2 => SpanChange::Format(FormatPatch::read(r)?),
            3 => SpanChange::Clear,
            4 => SpanChange::More(r.string(max)?),
            5 => SpanChange::Shift(r.bool()?),
            6 => SpanChange::Paragraph(
                *ParagraphFormat::ALL
                    .get(usize::from(r.u8()?))
                    .ok_or(WebErrorCode::BadFrame)?,
            ),
            _ => return Err(WebErrorCode::BadFrame),
        };
        // One that runs backwards or changes nothing is not canonical.
        if to < from || matches!(change, SpanChange::Format(patch) if patch.is_empty()) {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self { from, to, change })
    }
}

fn write_option<T>(w: &mut Writer, value: Option<T>, write: impl FnOnce(&mut Writer, T)) {
    w.bool(value.is_some());
    if let Some(value) = value {
        write(w, value);
    }
}

fn read_option<'a, T>(
    r: &mut Reader<'a>,
    read: impl FnOnce(&mut Reader<'a>) -> Result<T, WebErrorCode>,
) -> Result<Option<T>, WebErrorCode> {
    if r.bool()? {
        read(r).map(Some)
    } else {
        Ok(None)
    }
}

impl Trail {
    fn write(self, w: &mut Writer) {
        write_option(w, self.column, Writer::i32);
        write_option(w, self.left_down, Writer::bool);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            column: read_option(r, Reader::i32)?,
            left_down: read_option(r, Reader::bool)?,
        })
    }
}

impl CaretRequest {
    pub(crate) fn write(&self, w: &mut Writer) {
        write_option(w, self.cell, |w, cell| cell.write(w));
        w.i32(self.band[0]);
        w.i32(self.band[1]);
        match &self.ask {
            CaretAsk::Show(selection) => {
                w.u8(1);
                selection.write(w);
            }
            CaretAsk::Hit { point, unit, base } => {
                w.u8(2);
                w.i32(point.x);
                w.i32(point.y);
                w.u8(*unit as u8);
                write_option(w, *base, |w, base| base.write(w));
            }
            CaretAsk::Move {
                selection,
                motion,
                extend,
                trail,
                page,
            } => {
                w.u8(3);
                selection.write(w);
                w.u8(*motion as u8);
                w.bool(*extend);
                trail.write(w);
                w.u32(*page);
            }
            CaretAsk::All => w.u8(4),
            CaretAsk::Compose {
                selection,
                text,
                caret,
            } => {
                w.u8(5);
                selection.write(w);
                w.str(text);
                w.u32(*caret);
            }
            CaretAsk::Copy(selection) => {
                w.u8(6);
                selection.write(w);
            }
            CaretAsk::Changed(point) => {
                w.u8(7);
                point.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let cell = read_option(r, CellAt::read)?;
        let band = [r.i32()?, r.i32()?];
        if band[1] < band[0] {
            return Err(WebErrorCode::BadFrame);
        }
        let ask = match r.u8()? {
            1 => CaretAsk::Show(Selection::read(r)?),
            2 => CaretAsk::Hit {
                point: Point {
                    x: r.i32()?,
                    y: r.i32()?,
                },
                unit: match r.u8()? {
                    0 => Unit::Letter,
                    1 => Unit::Word,
                    2 => Unit::Paragraph,
                    _ => return Err(WebErrorCode::BadFrame),
                },
                base: read_option(r, Selection::read)?,
            },
            3 => CaretAsk::Move {
                selection: Selection::read(r)?,
                motion: *MOTIONS
                    .get(usize::from(r.u8()?))
                    .ok_or(WebErrorCode::BadFrame)?,
                extend: r.bool()?,
                trail: Trail::read(r)?,
                page: r.u32()?,
            },
            4 => CaretAsk::All,
            5 => {
                let selection = Selection::read(r)?;
                let text = r.string(MAX_WINDOW_TEXT_BYTES)?;
                let caret = r.u32()?;
                if !text.is_char_boundary(caret as usize) {
                    return Err(WebErrorCode::BadFrame);
                }
                CaretAsk::Compose {
                    selection,
                    text,
                    caret,
                }
            }
            6 => CaretAsk::Copy(Selection::read(r)?),
            7 => CaretAsk::Changed(TextPoint::read(r)?),
            _ => return Err(WebErrorCode::BadFrame),
        };
        Ok(Self { cell, band, ask })
    }
}

impl CaretView {
    pub(crate) fn write(&self, w: &mut Writer) {
        write_option(w, self.cell, |w, cell| cell.write(w));
        self.caret.write(w);
        self.anchor.write(w);
        self.trail.write(w);
        w.u8(self.marks | if self.look.is_some() { HAS_LOOK } else { 0 });
        w.u32(self.rects.len() as u32);
        for rect in &self.rects {
            write_rect(w, rect);
        }
        if let Some(look) = self.look {
            w.u16(look.any);
            w.u16(look.all);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Box<Self>, WebErrorCode> {
        let cell = read_option(r, CellAt::read)?;
        let caret = Caret::read(r)?;
        let anchor = TextPoint::read(r)?;
        let trail = Trail::read(r)?;
        let marks = r.u8()?;
        let has_look = marks & HAS_LOOK != 0;
        let marks = marks & !HAS_LOOK;
        if marks & !super::frame::marks::ALL != 0 {
            return Err(WebErrorCode::BadFrame);
        }
        let count = r.u32()? as usize;
        if count > MAX_SELECTION_RECTS {
            return Err(WebErrorCode::Limit);
        }
        let mut rects = Vec::with_capacity(count);
        for _ in 0..count {
            rects.push(read_rect(r)?);
        }
        let look = if has_look {
            let look = ParagraphLook {
                any: r.u16()?,
                all: r.u16()?,
            };
            if look.any & !ParagraphLook::BITS != 0 || look.all & !look.any != 0 {
                return Err(WebErrorCode::BadFrame);
            }
            Some(look)
        } else {
            None
        };
        Ok(Box::new(Self {
            cell,
            caret,
            anchor,
            trail,
            marks,
            rects,
            look,
        }))
    }
}
