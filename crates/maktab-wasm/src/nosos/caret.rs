//! Where a press and the keys bring the caret, and where it and the selection are drawn.
//!
//! The rules for arrows, words and the ends of lines are those of the desktop app: both
//! take them from `maktab_kit::caret`. Here they get the rows of the pages as the engine
//! laid them out. The text always flows in those rows: a press finds the nearest place
//! in the nearest row and never makes anything.

use super::{
    direction, is_stop, last_meant, list_level, mark_runs, paragraph_bits, paragraph_text,
    runs_rtl, section_rtl, NososAdapter, Open, Trace, PAGE_GAP, PX_PER_PT,
};
use crate::fonts::FontStore;
use maktab_kit::caret::{self as rules, outer, step, step_word, toward, word_beside, Rows, Spot};
use maktab_protocol::web::caret::MAX_SELECTION_RECTS;
use maktab_protocol::web::frame::{
    marks, Caret, CaretAsk, CaretRequest, CaretView, CellAt, Motion, ParagraphLook, Point, Trail,
    Unit, MAX_CARET_TEXT_BYTES,
};
use maktab_protocol::web::patch::{Affinity, Selection, TextPoint};
use maktab_protocol::web::WebErrorCode;
use nosos_core::{Block, BodyLine, Document, DocumentLayout, Paragraph, Rect, TextLine};
use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A line of a page: the page, and which of its lines.
type Row = (usize, usize);

/// Row, column and paragraph of a cell.
pub(super) type InCell = (usize, usize, usize);

/// How far a selection that goes on in the next paragraph reaches past the end of a
/// line, in points, so that empty lines are seen to be selected.
const PAST_THE_END: f32 = 4.;

/// The paragraph `cell` names in a block, or the block itself when it is one.
pub(super) fn paragraph_at(
    doc: &Document,
    block: usize,
    cell: Option<InCell>,
) -> Option<&Paragraph> {
    match (doc.blocks.get(block)?, cell) {
        (Block::Paragraph(paragraph), None) => Some(paragraph),
        (Block::Table(rows), Some((row, col, at))) => rows.get(row)?.get(col)?.paragraphs.get(at),
        _ => None,
    }
}

/// The bytes of the number or bullet a list item starts with. It is not text.
pub(super) fn mark_len(paragraph: &Paragraph) -> usize {
    let marks = paragraph.runs.iter();
    marks
        .take_while(|run| run.format.generated_marker)
        .map(|run| run.text.len())
        .sum()
}

/// A place in the text, with the side of a letter it is at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub block: usize,
    pub cell: Option<InCell>,
    pub byte: usize,
    pub side: Affinity,
}

impl Place {
    fn new(cell: Option<CellAt>, point: TextPoint) -> Self {
        let block = point.block as usize;
        Self {
            block: cell.map_or(block, |cell| cell.block as usize),
            cell: cell.map(|cell| (cell.row as usize, cell.col as usize, block)),
            byte: point.byte as usize,
            side: point.affinity,
        }
    }

    pub(super) fn point(&self) -> TextPoint {
        TextPoint {
            block: self.cell.map_or(self.block, |cell| cell.2) as u32,
            byte: self.byte as u32,
            affinity: self.side,
        }
    }

    pub(super) fn cell_at(&self) -> Option<CellAt> {
        self.cell.map(|(row, col, _)| CellAt {
            block: self.block as u32,
            row: row as u32,
            col: col as u32,
        })
    }

    /// Order in the document.
    pub(super) fn key(&self) -> (usize, Option<InCell>, usize) {
        (self.block, self.cell, self.byte)
    }

    fn same_paragraph(&self, other: &Self) -> bool {
        (self.block, self.cell) == (other.block, other.cell)
    }
}

/// Which rows the caret can get to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Within {
    Everywhere,
    /// A selection that starts in the body stays in the body.
    Body,
    /// One that starts in a cell stays in the cell.
    Cell(usize, usize, usize),
}

impl Within {
    fn of(place: &Place) -> Self {
        place.cell.map_or(Self::Body, |(row, col, _)| {
            Self::Cell(place.block, row, col)
        })
    }

    fn takes(self, src: &BodyLine) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Body => src.cell.is_none(),
            Self::Cell(block, row, col) => {
                src.block == block && src.cell.is_some_and(|c| (c.0, c.1) == (row, col))
            }
        }
    }
}

fn in_cell(src: &BodyLine) -> Option<InCell> {
    src.cell.map(|(row, col, at, _)| (row, col, at))
}

/// The rows of all pages that are laid out.
pub(super) struct Drawn<'a> {
    doc: &'a Document,
    layout: &'a DocumentLayout,
    /// Where each page starts, in document pixels.
    tops: Vec<i64>,
    within: Within,
    /// Where a selection that grows starts.
    anchor: Option<Place>,
    /// The places of the last row that was asked for.
    known: Cell<Option<(Row, usize, usize)>>,
}

impl<'a> Drawn<'a> {
    pub(super) fn new(doc: &'a Document, layout: &'a DocumentLayout) -> Self {
        let mut top = 0;
        let tops = layout.pages().iter().map(|page| {
            let at = top;
            top += (page.height * PX_PER_PT).ceil() as i64 + PAGE_GAP;
            at
        });
        Self {
            doc,
            layout,
            tops: tops.collect(),
            within: Within::Everywhere,
            anchor: None,
            known: Cell::new(None),
        }
    }

    fn growing(mut self, anchor: Option<Place>) -> Self {
        self.within = anchor.as_ref().map_or(Within::Everywhere, Within::of);
        self.anchor = anchor;
        self
    }

    fn source(&self, row: Row) -> Option<BodyLine> {
        self.layout.page_lines(row.0).get(row.1).copied()
    }

    pub(super) fn line(&self, src: &BodyLine) -> &'a TextLine {
        &self.layout.pages()[src.page].lines[src.line]
    }

    fn of_row(&self, row: Row) -> Option<&'a Paragraph> {
        let src = self.source(row)?;
        paragraph_at(self.doc, src.block, in_cell(&src))
    }

    /// The carets come from the left, two for each letter: its sides. The break at the
    /// end of a page has one of its two taken away.
    fn carets(&self, row: Row) -> &'a [nosos_text::Caret] {
        let Some(src) = self.source(row) else {
            return &[];
        };
        let line = &self.line(&src).line;
        let odd = line.carets.len() % 2;
        if line.rtl {
            &line.carets[odd..]
        } else {
            &line.carets[..line.carets.len() - odd]
        }
    }

    /// How far a spot is from the left of its row.
    fn x(&self, spot: Spot<Row>) -> f32 {
        let carets = self.carets(spot.row);
        let caret = carets.get(2 * spot.left).or(carets.last());
        // A line without letters has its caret where it starts to be read.
        let empty = || {
            let src = self.source(spot.row)?;
            let line = self.line(&src);
            let only = line.line.carets.first().map(|caret| caret.x);
            Some(only.unwrap_or(if line.line.rtl { line.bounds.w } else { 0. }))
        };
        caret.map_or_else(|| empty().unwrap_or(0.), |caret| caret.x)
    }

    fn at_x(&self, row: Row, at: usize, x: f32) -> Spot<Row> {
        match self.carets(row).iter().position(|caret| caret.x == x) {
            Some(i) => Spot {
                row,
                at,
                left: i.div_ceil(2),
            },
            None => self.spot(row, at),
        }
    }

    /// Beside the letter before a place. The place after a picture that floats has no
    /// letter at it: there it is the end of what comes before.
    fn spot(&self, row: Row, at: usize) -> Spot<Row> {
        let beside = |at: usize| {
            let mut letters = (0..self.letters(row)).filter_map(|i| self.letter(row, i));
            letters.any(|(a, b)| a == at || b == at)
        };
        if beside(at) {
            return rules::spot(self, row, at);
        }
        let before = self.carets(row).iter().filter(|caret| caret.byte <= at);
        let Some(near) = before.min_by_key(|caret| at - caret.byte) else {
            return rules::spot(self, row, at);
        };
        if beside(near.byte) {
            let near = rules::spot(self, row, near.byte);
            return Spot { at, ..near };
        }
        self.at_x(row, at, near.x)
    }

    /// The row a place is in, and where in it the caret is drawn.
    fn stand(&self, place: &Place) -> Option<Spot<Row>> {
        let mut row = self
            .layout
            .find_line_for_cursor(place.block, place.cell, place.byte)?;
        // At a break without a space the end of one row and the start of the next are
        // one place in the text.
        if place.side == Affinity::Upstream
            && self.line(&self.source(row)?).line.range.start == place.byte
        {
            let above = self.row_beside(row, false);
            row = above
                .filter(|above| self.same_paragraph(*above, row))
                .unwrap_or(row);
        }
        if place.side == Affinity::Downstream {
            // Beside the letter after it.
            let after = (0..self.letters(row)).find_map(|i| {
                let (a, b) = self.letter(row, i)?;
                (a.min(b) == place.byte).then_some(if a < b { i } else { i + 1 })
            });
            if let Some(left) = after {
                return Some(Spot {
                    row,
                    at: place.byte,
                    left,
                });
            }
        }
        Some(self.spot(row, place.byte))
    }

    /// The place of a spot, with the letter it is drawn beside.
    fn place(&self, spot: Spot<Row>) -> Option<Place> {
        let src = self.source(spot.row)?;
        let left = spot
            .left
            .checked_sub(1)
            .and_then(|i| self.letter(spot.row, i));
        let right = self.letter(spot.row, spot.left);
        let before = left.is_some_and(|(a, b)| b == spot.at && a < b)
            || right.is_some_and(|(a, b)| a == spot.at && b < a);
        let after = left.is_some_and(|(a, b)| b == spot.at && b < a)
            || right.is_some_and(|(a, b)| a == spot.at && a < b);
        Some(Place {
            block: src.block,
            cell: in_cell(&src),
            byte: spot.at,
            side: if before || !after {
                Affinity::Upstream
            } else {
                Affinity::Downstream
            },
        })
    }

    /// The place of a row that is the closest to `x`, in points from the left of the page.
    fn near(&self, row: Row, x: f32) -> Option<Spot<Row>> {
        let line = self.line(&self.source(row)?);
        let caret = line.line.hit(x - line.bounds.x);
        let range = self.range(row);
        let at = caret.byte.clamp(range.start, range.end);
        let near = if at == caret.byte {
            self.at_x(row, at, caret.x)
        } else {
            self.spot(row, at)
        };
        Some(outer(self, near))
    }

    /// The start or the end of a row for who reads it.
    fn edge(&self, row: Row, end: bool) -> Spot<Row> {
        let range = self.range(row);
        self.spot(row, if end { range.end } else { range.start })
    }

    /// The rows of a block, on all its pages.
    pub(super) fn rows_of(&self, block: usize) -> impl Iterator<Item = (BodyLine, Row)> + '_ {
        let first = self.layout.find_first_line_of_block(block);
        let pages = first.map_or(0..0, |(page, _)| page..self.layout.pages().len());
        pages
            .map(|page| (page, self.layout.page_lines(page)))
            .take_while(move |(_, lines)| lines.first().is_none_or(|src| src.block <= block))
            .flat_map(|(page, lines)| {
                let rows = lines.iter().enumerate();
                rows.map(move |(line, src)| (*src, (page, line)))
            })
            .filter(move |(src, _)| src.block == block)
    }

    fn beside(&self, from: Row, down: bool) -> Option<Row> {
        if down {
            self.layout.next_line(from.0, from.1)
        } else {
            self.layout.prev_line(from.0, from.1)
        }
    }

    /// The row after another one or before it, as they are read. In a table that is one
    /// of the same cell, or else of the next cell: the rows of all its columns are drawn
    /// side by side.
    fn row_beside(&self, from: Row, down: bool) -> Option<Row> {
        let key = |src: &BodyLine| (in_cell(src), self.line(src).line.range.start);
        let here = self.source(from)?;
        let mut near = self.beside(from, down);
        if here.cell.is_some() {
            let own = key(&here);
            let rows = self.rows_of(here.block).map(|(src, row)| (key(&src), row));
            let found = if down {
                rows.filter(|(key, _)| *key > own).min()
            } else {
                rows.filter(|(key, _)| *key < own).max()
            };
            if let Some((_, row)) = found {
                return Some(row);
            }
            while near.and_then(|row| self.source(row))?.block == here.block {
                near = near.and_then(|row| self.beside(row, down));
            }
        }
        let there = near.and_then(|row| self.source(row))?;
        if there.cell.is_none() {
            return near;
        }
        let rows = self.rows_of(there.block).map(|(src, row)| (key(&src), row));
        let entry = if down { rows.min() } else { rows.max() };
        entry.map(|(_, row)| row)
    }

    /// The row under another one or above it, for the up and down keys: in a table the
    /// next one of the cell, or else the cell of the next table row that `x` is in.
    fn row_beyond(&self, from: Row, down: bool, x: f32) -> Option<Row> {
        let here = self.source(from)?;
        let start = |src: &BodyLine| self.line(src).line.range.start;
        // The first row of a cell from above, the last one from below.
        let entry = |block: usize, row: usize| {
            let rows = self.rows_of(block);
            let rows = rows.filter(|(src, _)| src.cell.is_some_and(|c| c.0 == row));
            let away = |src: &BodyLine| {
                let area = src.cell.map_or(self.line(src).bounds, |c| c.3);
                ((area.x - x).max(x - area.x - area.w).max(0.) * 16.) as i64
            };
            let rank = |src: &BodyLine| {
                let at = src.cell.map_or(0, |c| c.2);
                (at, start(src))
            };
            let near = rows.min_by(|(a, _), (b, _)| {
                let order = rank(a).cmp(&rank(b));
                away(a)
                    .cmp(&away(b))
                    .then(if down { order } else { order.reverse() })
            });
            near.map(|(_, row)| row)
        };
        let mut near = self.beside(from, down);
        if let Some((row, col, at, _)) = here.cell {
            let own = (at, start(&here));
            let rows = self.rows_of(here.block).filter_map(|(src, line)| {
                let cell = src.cell.filter(|c| (c.0, c.1) == (row, col))?;
                Some(((cell.2, start(&src)), line))
            });
            let found = if down {
                rows.filter(|(key, _)| *key > own).min()
            } else {
                rows.filter(|(key, _)| *key < own).max()
            };
            if let Some((_, line)) = found {
                return Some(line);
            }
            let rows = self.rows_of(here.block);
            let others = rows.filter_map(|(src, _)| Some(src.cell?.0));
            let next = if down {
                others.filter(|other| *other > row).min()
            } else {
                others.filter(|other| *other < row).max()
            };
            if let Some(next) = next {
                return entry(here.block, next);
            }
            while near.and_then(|row| self.source(row))?.block == here.block {
                near = near.and_then(|row| self.beside(row, down));
            }
        }
        let there = near.and_then(|row| self.source(row))?;
        if there.cell.is_none() {
            return near;
        }
        let rows = self.rows_of(there.block);
        let rows = rows.filter_map(|(src, _)| Some(src.cell?.0));
        let row = if down { rows.min() } else { rows.max() };
        entry(there.block, row?)
    }

    /// Whether the caret can be in a row.
    fn open(&self, row: Row) -> bool {
        self.source(row).is_some_and(|src| self.within.takes(&src))
    }

    /// The first row or the last one.
    fn end_row(&self, last: bool) -> Option<Row> {
        let pages = 0..self.layout.pages().len();
        let rows = pages
            .flat_map(|page| (0..self.layout.page_lines(page).len()).map(move |line| (page, line)));
        let mut rows = rows.filter(|row| self.open(*row));
        if !last {
            return rows.next();
        }
        // Side by side in a table, the last one drawn need not be the last one read.
        let row = rows.next_back()?;
        let src = self.source(row)?;
        let key = |src: &BodyLine| (in_cell(src), self.line(src).line.range.start);
        self.rows_of(src.block)
            .filter(|(src, _)| self.within.takes(src))
            .max_by_key(|(src, _)| key(src))
            .map(|(_, row)| row)
    }

    /// The nearest place to a point of the document.
    fn hit(&self, point: Point) -> Option<(Spot<Row>, f32)> {
        let y = i64::from(point.y);
        let x = point.x as f32 / PX_PER_PT;
        let on = self.tops.partition_point(|top| *top <= y).max(1) - 1;
        let py = (y - self.tops.get(on)?) as f32 / PX_PER_PT;
        let distance = |src: &BodyLine| {
            let area = src.cell.map_or(self.line(src).bounds, |cell| cell.3);
            let down = (area.y - py).max(py - area.y - area.h).max(0.);
            let across = if src.cell.is_some() {
                (area.x - x).max(x - area.x - area.w).max(0.)
            } else {
                0.
            };
            let line = self.line(src).bounds;
            let inside = (line.y - py).max(py - line.y - line.h).max(0.);
            (across.hypot(down), inside)
        };
        let nearest = |page: usize| {
            let lines = self.layout.page_lines(page).iter().enumerate();
            lines
                .filter(|(_, src)| self.within.takes(src))
                .map(|(line, src)| (distance(src), (page, line)))
                .min_by(|(a, _), (b, _)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
        };
        let last = self.end_row(true)?;
        if let Some((_, row)) = nearest(on) {
            let line = self.line(&self.source(row)?).bounds;
            // Under the last line of all is the end of the text.
            if row == last && py > line.y + line.h && self.source(row)?.cell.is_none() {
                return Some((self.edge(row, true), x));
            }
            return Some((self.near(row, x)?, x));
        }
        // A page without text, such as one that is all picture.
        if let Some((_, row)) = (0..on).rev().find_map(nearest) {
            return Some((self.edge(row, true), x));
        }
        let (_, row) = (on..self.layout.pages().len()).find_map(nearest)?;
        Some((self.edge(row, false), x))
    }

    /// The word or the paragraph at a point.
    fn whole(&self, at: Place, spot: Spot<Row>, x: f32, unit: Unit) -> Option<(Place, Place)> {
        let paragraph = paragraph_at(self.doc, at.block, at.cell)?;
        let text = paragraph_text(paragraph);
        let first = mark_len(paragraph);
        let range = match unit {
            Unit::Letter => at.byte..at.byte,
            Unit::Paragraph => first..text.len(),
            Unit::Word => {
                // The letter under the pointer says which word.
                let line = self.line(&self.source(spot.row)?);
                let x = x - line.bounds.x;
                let carets = self.carets(spot.row);
                let under = carets
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|sides| sides[0].x <= x && x < sides[1].x)
                    .map(|sides| sides[0].byte.min(sides[1].byte));
                // Beside the line it is the last letter there.
                let before = text.get(..at.byte).unwrap_or_default();
                let before = before.char_indices().next_back().map_or(0, |(at, _)| at);
                let letter = under.min().unwrap_or(before).clamp(first, text.len());
                let mut before = None;
                let mut found = None;
                for (start, word) in text.split_word_bound_indices() {
                    let range = start..start + word.len();
                    if range.end <= first {
                        continue;
                    }
                    let blank = word.trim().is_empty();
                    if range.contains(&letter) {
                        // A space belongs to the word before it, as in Word.
                        found = before.clone().filter(|_| blank).or(Some(range));
                        break;
                    }
                    if !blank || before.is_none() {
                        before = Some(range);
                    }
                }
                // The end of the paragraph belongs to its last word.
                let word = found.or(before).unwrap_or(first..first);
                word.start.max(first)..word.end.max(first)
            }
        };
        let place = |byte, side| Place { byte, side, ..at };
        Some((
            place(range.start, Affinity::Downstream),
            place(range.end, Affinity::Upstream),
        ))
    }

    /// Where the text inside `band` is selected.
    fn rects(&self, from: &Place, to: &Place, band: [i32; 2]) -> Vec<[i32; 4]> {
        let mut rects = Vec::new();
        if from.key() == to.key() {
            return rects;
        }
        let mut cells: Vec<(usize, usize, usize, usize)> = Vec::new();
        for (page, top) in self.tops.iter().enumerate() {
            let height = self.layout.pages()[page].height * PX_PER_PT;
            if *top > i64::from(band[1]) {
                break;
            }
            if top + (height as i64) < i64::from(band[0]) {
                continue;
            }
            let lines = self.layout.page_lines(page);
            for src in lines {
                if src.block < from.block {
                    continue;
                }
                if src.block > to.block {
                    break;
                }
                let line = self.line(src);
                let whole = (from.block..=to.block).contains(&src.block) && from.block != to.block;
                if let (Some((row, col, _, area)), true) = (src.cell, whole) {
                    // A table between two paragraphs is selected with all its cells.
                    let key = (page, src.block, row, col);
                    if !cells.contains(&key) {
                        cells.push(key);
                        rects.push(self.rect(*top, area));
                    }
                    continue;
                }
                let here = Place {
                    block: src.block,
                    cell: in_cell(src),
                    byte: 0,
                    side: Affinity::Upstream,
                };
                let at = |place: &Place, before: usize, after: usize| match (here.block, here.cell)
                    .cmp(&(place.block, place.cell))
                {
                    std::cmp::Ordering::Less => after,
                    std::cmp::Ordering::Equal => place.byte,
                    std::cmp::Ordering::Greater => before,
                };
                // The first of the two is behind this paragraph, or the last one before it.
                let start = at(from, 0, usize::MAX);
                let end = at(to, 0, usize::MAX);
                if start == usize::MAX || end == 0 && !here.same_paragraph(to) {
                    continue;
                }
                let band = [band[0], band[1]].map(i64::from);
                let y = self.rect(*top, line.bounds);
                if i64::from(y[1]) > band[1] || i64::from(y[1] + y[3]) < band[0] {
                    continue;
                }
                let bounds = line.bounds;
                for part in line.line.selection(start..end) {
                    let part = Rect {
                        x: bounds.x + part.start,
                        w: part.end - part.start,
                        ..bounds
                    };
                    rects.push(self.rect(*top, part));
                }
                // The break at the end of the paragraph is selected too.
                let len = paragraph_at(self.doc, src.block, here.cell)
                    .map_or(0, |p| p.runs.iter().map(|run| run.text.len()).sum());
                if end == usize::MAX && line.line.range.end >= len {
                    let x = if line.line.rtl {
                        bounds.x - PAST_THE_END
                    } else {
                        bounds.x + bounds.w
                    };
                    let part = Rect {
                        x,
                        w: PAST_THE_END,
                        ..bounds
                    };
                    rects.push(self.rect(*top, part));
                }
                if rects.len() >= MAX_SELECTION_RECTS {
                    rects.truncate(MAX_SELECTION_RECTS);
                    return rects;
                }
            }
        }
        rects
    }

    /// A part of a page in document pixels.
    fn rect(&self, top: i64, r: Rect) -> [i32; 4] {
        let px = |value: f32| (value * PX_PER_PT).round() as i64;
        let (left, upper) = (px(r.x), top + px(r.y));
        let (right, lower) = (px(r.x + r.w), top + px(r.y + r.h));
        [left, upper, (right - left).max(1), (lower - upper).max(1)]
            .map(|v| v.clamp(0, i64::from(i32::MAX)) as i32)
    }

    /// The caret at a spot, as high as its letters.
    fn caret(&self, spot: Spot<Row>) -> Option<[i32; 4]> {
        let src = self.source(spot.row)?;
        let line = self.line(&src);
        let metrics = &line.line.metrics;
        let (y, h) = if metrics.ascent > 0. {
            let high = metrics.ascent + metrics.descent;
            (line.baseline() - metrics.ascent, high)
        } else {
            (line.bounds.y, line.bounds.h)
        };
        let area = Rect {
            x: line.bounds.x + self.x(spot),
            y,
            w: 0.,
            h,
        };
        Some(self.rect(*self.tops.get(src.page)?, area))
    }

    /// All the lines of a paragraph.
    fn bounds(&self, place: &Place) -> Option<[i32; 4]> {
        let lines = self.rows_of(place.block);
        let lines = lines.filter(|(src, _)| in_cell(src) == place.cell);
        let rects = lines.filter_map(|(src, _)| {
            Some(self.rect(*self.tops.get(src.page)?, self.line(&src).bounds))
        });
        rects.reduce(|a, b| {
            let (left, upper) = (a[0].min(b[0]), a[1].min(b[1]));
            let right = (a[0] + a[2]).max(b[0] + b[2]);
            let lower = (a[1] + a[3]).max(b[1] + b[3]);
            [left, upper, right - left, lower - upper]
        })
    }

    /// Every paragraph from one place to another with the bytes that are selected.
    fn stretches(&self, from: &Place, to: &Place) -> Vec<(&'a Paragraph, Range<usize>, Joint)> {
        let mut out = Vec::new();
        let mut push = |paragraph: &'a Paragraph, here: (usize, Option<InCell>), joint| {
            let len = paragraph
                .runs
                .iter()
                .map(|run| run.text.len())
                .sum::<usize>();
            let first = mark_len(paragraph);
            let start = if here == (from.block, from.cell) {
                from.byte
            } else {
                first
            };
            let end = if here == (to.block, to.cell) {
                to.byte
            } else {
                len
            };
            out.push((paragraph, start.max(first)..end.max(first), joint));
        };
        if let (Some((row, col, first)), Some((_, _, last))) = (from.cell, to.cell) {
            for at in first..=last {
                let cell = Some((row, col, at));
                if let Some(paragraph) = paragraph_at(self.doc, from.block, cell) {
                    push(paragraph, (from.block, cell), Joint::Line);
                }
            }
            return out;
        }
        let blocks = self.doc.blocks.iter().enumerate();
        for (block, content) in blocks.skip(from.block).take(to.block + 1 - from.block) {
            match content {
                Block::Paragraph(paragraph) => push(paragraph, (block, None), Joint::Line),
                Block::Table(rows) => {
                    for (r, row) in rows.iter().enumerate() {
                        for (c, cell) in row.iter().enumerate() {
                            for (at, paragraph) in cell.paragraphs.iter().enumerate() {
                                let joint = match at {
                                    0 if c > 0 => Joint::Column,
                                    _ => Joint::Line,
                                };
                                push(paragraph, (block, Some((r, c, at))), joint);
                            }
                        }
                    }
                }
                Block::Break => {}
            }
        }
        out
    }
}

/// What stands before a paragraph in copied text.
#[derive(Clone, Copy, PartialEq)]
enum Joint {
    Line,
    Column,
}

impl Rows for Drawn<'_> {
    type Row = Row;

    fn below(&self, row: Row) -> Option<Row> {
        let mut next = self.row_beside(row, true)?;
        while !self.open(next) {
            next = self.row_beside(next, true)?;
        }
        Some(next)
    }

    fn above(&self, row: Row) -> Option<Row> {
        let mut next = self.row_beside(row, false)?;
        while !self.open(next) {
            next = self.row_beside(next, false)?;
        }
        Some(next)
    }

    fn same_paragraph(&self, a: Row, b: Row) -> bool {
        let paragraph = |row| self.source(row).map(|src| (src.block, in_cell(&src)));
        paragraph(a) == paragraph(b)
    }

    fn starts_right(&self, row: Row) -> bool {
        self.source(row).is_some_and(|src| self.line(&src).line.rtl)
    }

    fn range(&self, row: Row) -> Range<usize> {
        if let Some((_, start, end)) = self.known.get().filter(|known| known.0 == row) {
            return start..end;
        }
        let Some(src) = self.source(row) else {
            return 0..0;
        };
        let range = self.line(&src).line.range.clone();
        let start = range.start.max(self.of_row(row).map_or(0, mark_len));
        let goes_on = |next: &Row| self.same_paragraph(row, *next);
        let end = if self.row_beside(row, true).filter(goes_on).is_some() {
            // The break itself, or the space where the line is broken.
            let text = self.paragraph(row);
            let shown = text.get(range.clone()).unwrap_or_default();
            let shown = shown
                .strip_suffix('\n')
                .unwrap_or_else(|| shown.trim_end_matches(' '));
            range.start + shown.len()
        } else {
            range.end
        }
        .max(start);
        self.known.set(Some((row, start, end)));
        start..end
    }

    fn letters(&self, row: Row) -> usize {
        self.carets(row).len() / 2
    }

    fn letter(&self, row: Row, letter: usize) -> Option<(usize, usize)> {
        let sides = self.carets(row).get(2 * letter..2 * letter + 2)?;
        let [a, b] = [sides[0], sides[1]];
        let range = self.range(row);
        // What takes no room in the line, such as the place of a picture that floats, is
        // passed with the letter beside it.
        let shown =
            a.x != b.x && a.byte.min(b.byte) >= range.start && a.byte.max(b.byte) <= range.end;
        shown.then_some((a.byte, b.byte))
    }

    fn paragraph(&self, row: Row) -> Cow<'_, str> {
        self.of_row(row).map_or("".into(), |p| match &p.runs[..] {
            [run] => run.text.as_str().into(),
            _ => paragraph_text(p).into(),
        })
    }

    fn anchor(&self, row: Row) -> Option<usize> {
        let src = self.source(row)?;
        let anchor = self.anchor.as_ref()?;
        let here = (src.block, in_cell(&src));
        Some(match (anchor.block, anchor.cell).cmp(&here) {
            std::cmp::Ordering::Less => 0,
            std::cmp::Ordering::Equal => anchor.byte,
            std::cmp::Ordering::Greater => usize::MAX,
        })
    }
}

/// A selection as places, with what goes on to the next key.
struct Chosen {
    anchor: Place,
    focus: Place,
    trail: Trail,
}

impl Chosen {
    fn at(place: Place) -> Self {
        Self {
            anchor: place,
            focus: place,
            trail: Trail::default(),
        }
    }
}

impl Drawn<'_> {
    /// Where the top of a page is, in document pixels.
    pub(super) fn top(&self, page: usize) -> Option<i64> {
        self.tops.get(page).copied()
    }

    /// The nearest place of the body to a point, never one in a table.
    pub(super) fn hit_body(mut self, point: Point) -> Option<TextPoint> {
        self.within = Within::Body;
        let (spot, _) = self.hit(point)?;
        Some(self.place(spot)?.point())
    }

    /// Where a key brings the caret.
    fn moved(
        &self,
        selection: (Place, Place),
        motion: Motion,
        extend: bool,
        trail: Trail,
        page: u32,
    ) -> Option<Chosen> {
        let (anchor, focus) = selection;
        let Some(now) = self.stand(&focus) else {
            return self.leave(&focus, motion);
        };
        let chosen = anchor.key() != focus.key();
        let finish = |spot: Spot<Row>, trail: Trail| {
            let focus = self.place(spot)?;
            Some(Chosen {
                anchor: if extend { anchor } else { focus },
                focus,
                trail,
            })
        };
        let still = Trail::default();
        match motion {
            Motion::Left | Motion::Right => {
                let right = motion == Motion::Right;
                // Without Shift an arrow first ends the selection, on its side.
                if chosen && !extend {
                    return finish(toward(self, now, self.stand(&anchor)?, right), still);
                }
                let (to, left_down) = step(self, now, right, trail.left_down);
                finish(self.after_mark(to), Trail { left_down, ..still })
            }
            Motion::WordLeft | Motion::WordRight => {
                let right = motion == Motion::WordRight;
                let (to, left_down) = step_word(self, now, right, trail.left_down);
                finish(self.after_mark(to), Trail { left_down, ..still })
            }
            Motion::WordBack | Motion::WordOn => {
                let on = motion == Motion::WordOn;
                let paragraph = paragraph_at(self.doc, focus.block, focus.cell)?;
                let text = paragraph_text(paragraph);
                let first = mark_len(paragraph);
                let body = text.get(first..)?;
                // The rules tell the direction of a line by its first letter. A paragraph
                // has its own, which a mark in front of the text tells.
                let way = if self.starts_right(now.row) {
                    "\u{200f} "
                } else {
                    "\u{200e} "
                };
                let from = way.len() + focus.byte.saturating_sub(first);
                let to = word_beside(&format!("{way}{body}"), from, on)
                    .map_or(if on { body.len() } else { 0 }, |to| {
                        to.saturating_sub(way.len())
                    });
                let byte = (first + to).min(text.len());
                let focus = Place { byte, ..focus };
                Some(Chosen {
                    anchor: if extend { anchor } else { focus },
                    focus,
                    trail: still,
                })
            }
            Motion::Up | Motion::Down => {
                let down = motion == Motion::Down;
                // From a selection without Shift, from its end on that side.
                let now = if chosen && !extend {
                    let other = self.stand(&anchor)?;
                    if (anchor.key() > focus.key()) == down {
                        other
                    } else {
                        now
                    }
                } else {
                    now
                };
                let x = trail
                    .column
                    .map_or_else(|| self.column(now), |x| Some(x as f32 / PX_PER_PT))?;
                let trail = Trail {
                    column: Some((x * PX_PER_PT).round() as i32),
                    ..still
                };
                let mut row = self.row_beyond(now.row, down, x);
                while row.is_some_and(|row| !self.open(row)) {
                    row = self.row_beyond(row?, down, x);
                }
                match row {
                    Some(row) => finish(self.near(row, x)?, trail),
                    // Nothing is further that way but the end of the text.
                    None => finish(self.edge(now.row, down), trail),
                }
            }
            Motion::PageUp | Motion::PageDown => {
                let x = trail
                    .column
                    .map_or_else(|| self.column(now), |x| Some(x as f32 / PX_PER_PT))?;
                let column = (x * PX_PER_PT).round() as i32;
                let caret = self.caret(now)?;
                let far = i32::try_from(page).unwrap_or(i32::MAX);
                let middle = caret[1].saturating_add(caret[3] / 2);
                let y = if motion == Motion::PageDown {
                    middle.saturating_add(far)
                } else {
                    middle.saturating_sub(far)
                };
                let (to, _) = self.hit(Point { x: column, y })?;
                finish(
                    to,
                    Trail {
                        column: Some(column),
                        ..still
                    },
                )
            }
            Motion::LineStart => finish(self.edge(now.row, false), still),
            Motion::LineEnd => finish(self.edge(now.row, true), still),
            Motion::LineLeft | Motion::LineRight => {
                let end = (motion == Motion::LineLeft) == self.starts_right(now.row);
                finish(self.edge(now.row, end), still)
            }
            Motion::Start => finish(self.edge(self.end_row(false)?, false), still),
            Motion::End => finish(self.edge(self.end_row(true)?, true), still),
            Motion::NextCell | Motion::PreviousCell => {
                focus.cell?;
                match self.cell_beside(&focus, motion == Motion::NextCell) {
                    Some(at) => {
                        let focus = self.place(self.edge(at, false))?;
                        Some(Chosen::at(focus))
                    }
                    None => Some(Chosen {
                        anchor,
                        focus,
                        trail: still,
                    }),
                }
            }
        }
    }

    /// The first row of the next cell with text that is drawn, or of the one before.
    fn cell_beside(&self, from: &Place, next: bool) -> Option<Row> {
        let (row, col, _) = from.cell?;
        let cells = self.rows_of(from.block).filter_map(|(src, at)| {
            let cell = src.cell?;
            let start = self.line(&src).line.range.start;
            Some(((cell.0, cell.1), (cell.2, start), at))
        });
        let beside = if next {
            cells
                .filter(|(cell, ..)| *cell > (row, col))
                .min_by_key(|(cell, place, _)| (*cell, *place))
        } else {
            let before = cells.filter(|(cell, ..)| *cell < (row, col));
            before.min_by_key(|(cell, place, _)| (std::cmp::Reverse(*cell), *place))
        };
        beside.map(|(_, _, at)| at)
    }

    /// From a paragraph that could not be laid out: to the start of the text after it, or
    /// the end of the text before it. Tab goes to the next cell, as from any other text. From
    /// the last one it finds only other text of the same cell, which tells that it is the last.
    fn leave(&self, from: &Place, motion: Motion) -> Option<Chosen> {
        let paragraph = paragraph_at(self.doc, from.block, from.cell)?;
        let rtl = runs_rtl(paragraph, section_rtl(self.doc, from.block));
        let on = match motion {
            Motion::Left | Motion::WordLeft | Motion::LineLeft => rtl,
            Motion::Right | Motion::WordRight | Motion::LineRight => !rtl,
            Motion::WordOn
            | Motion::Down
            | Motion::PageDown
            | Motion::LineEnd
            | Motion::End
            | Motion::NextCell => true,
            Motion::WordBack
            | Motion::Up
            | Motion::PageUp
            | Motion::LineStart
            | Motion::Start
            | Motion::PreviousCell => false,
        };
        let tab = matches!(motion, Motion::NextCell | Motion::PreviousCell);
        let next = tab.then(|| self.cell_beside(from, on)).flatten();
        if let Some(row) = next {
            return Some(Chosen::at(self.place(self.edge(row, false))?));
        }
        let here = (from.block, from.cell);
        let own = Within::of(from);
        let beside = |on: bool| {
            let pages = 0..self.layout.pages().len();
            let rows = pages.flat_map(|page| {
                let lines = self.layout.page_lines(page).iter().enumerate();
                lines.map(move |(line, src)| (src, (page, line)))
            });
            let rows = rows
                .filter(|(src, _)| self.within.takes(src) && (!tab || own.takes(src)))
                .map(|(src, row)| {
                    let start = self.line(src).line.range.start;
                    ((src.block, in_cell(src)), start, row)
                });
            if on {
                rows.filter(|(at, ..)| *at > here).min()
            } else {
                rows.filter(|(at, ..)| *at < here).max()
            }
        };
        let (row, after) = match beside(on) {
            Some((.., row)) => (row, on),
            None => (beside(!on)?.2, !on),
        };
        Some(Chosen::at(self.place(self.edge(row, !after))?))
    }

    /// The rules do not know where the mark of an item without text ends.
    fn after_mark(&self, spot: Spot<Row>) -> Spot<Row> {
        let mut letters = 0..self.letters(spot.row);
        if letters.all(|i| self.letter(spot.row, i).is_none()) {
            self.spot(spot.row, spot.at)
        } else {
            spot
        }
    }

    /// How far a spot is from the left of the page.
    fn column(&self, spot: Spot<Row>) -> Option<f32> {
        Some(self.line(&self.source(spot.row)?).bounds.x + self.x(spot))
    }
}

impl Open {
    /// Move a place that comes from the shell onto a letter of the text that is there.
    fn checked(&self, cell: Option<CellAt>, point: TextPoint) -> Result<Place, WebErrorCode> {
        self.fit(Place::new(cell, point))
    }

    /// The nearest place in the paragraph of `place` where a caret can be. A table or a page
    /// break has none, which is told apart from a block that is not there: who looks for the
    /// first paragraph goes on behind it.
    pub(super) fn fit(&self, mut place: Place) -> Result<Place, WebErrorCode> {
        let paragraph = paragraph_at(self.doc(), place.block, place.cell);
        let paragraph = paragraph.ok_or(match self.doc().blocks.get(place.block) {
            Some(_) if place.cell.is_none() => WebErrorCode::Unsupported,
            _ => WebErrorCode::Conflict,
        })?;
        let text = paragraph_text(paragraph);
        let byte = place.byte.min(text.len());
        let byte = nosos_text::clamp_grapheme_boundary(&text, byte);
        debug_assert!(is_stop(&text, byte));
        place.byte = byte.max(mark_len(paragraph));
        Ok(place)
    }

    /// What was selected when the last edit was made. Taking it back selects that again,
    /// and so does doing it again when only the look changed.
    pub(super) fn selected(&mut self, before: u64, cell: Option<CellAt>, selection: Selection) {
        let now = self.session.revision();
        if let Some(trace) = self.undone.as_mut() {
            if let Some(ends) = trace.ends {
                // Numbers and bullets changed: what was selected still is, beside them.
                let moved = |mut point: TextPoint| {
                    let end = ends.iter().find(|end| end.0 == point.block as usize);
                    let by = end.map_or(0, |end| end.1);
                    point.byte = (point.byte as usize).saturating_add_signed(by) as u32;
                    Place::new(cell, point)
                };
                trace.place = moved(selection.focus);
                trace.from = Some(moved(selection.anchor));
                if now != before {
                    self.reached.insert(now, *trace);
                }
            }
        }
        if now == before {
            return;
        }
        let place = Place::new(cell, selection.focus);
        let from = Some(Place::new(cell, selection.anchor));
        if let Some(trace) = self.left.get_mut(&before) {
            *trace = Trace {
                place,
                from,
                ..*trace
            };
        }
        if let Some(trace) = self.reached.get_mut(&now) {
            // Where a number or bullet went, the places are not the same any more.
            if trace.look.is_some() && trace.longer == 0 && trace.ends.is_none() {
                *trace = Trace {
                    place,
                    from,
                    ..*trace
                };
            }
        }
    }

    /// Where the selection starts and the caret goes after an edit was taken back or done
    /// again: to that edit, with what was selected then, as in Word and the desktop app.
    /// When only the look changed, a caret that was there stays.
    fn changed_place(
        &self,
        cell: Option<CellAt>,
        point: TextPoint,
    ) -> Result<(Place, Place), WebErrorCode> {
        let was = Place::new(cell, point);
        let one = |place: Result<Place, WebErrorCode>| place.map(|place| (place, place));
        let Some(trace) = self.undone else {
            return one(self.fit(was));
        };
        let to = trace.place;
        if let Some(from) = trace.from {
            return Ok((self.fit(from)?, self.fit(to)?));
        }
        let paragraph = |place: &Place| place.cell.map_or(place.block, |cell| cell.2);
        let beside = match (was.cell, to.cell) {
            (Some(a), Some(b)) => (was.block, a.0, a.1) == (to.block, b.0, b.1),
            (a, b) => a.is_none() && b.is_none(),
        };
        match trace.look {
            Some(from) if beside && (from..=paragraph(&to)).contains(&paragraph(&was)) => {
                let longer = if paragraph(&was) == paragraph(&to) {
                    trace.longer
                } else {
                    0
                };
                one(self.fit(Place {
                    byte: was.byte.saturating_add_signed(longer),
                    ..was
                }))
            }
            _ => one(self.fit(to)),
        }
    }

    fn chosen(
        &self,
        cell: Option<CellAt>,
        selection: Selection,
    ) -> Result<(Place, Place), WebErrorCode> {
        Ok((
            self.checked(cell, selection.anchor)?,
            self.checked(cell, selection.focus)?,
        ))
    }

    fn view(
        &self,
        drawn: &Drawn<'_>,
        chosen: &Chosen,
        band: [i32; 2],
    ) -> Result<CaretView, WebErrorCode> {
        let Chosen {
            anchor,
            focus,
            trail,
        } = chosen;
        let paragraph =
            paragraph_at(self.doc(), focus.block, focus.cell).ok_or(WebErrorCode::Conflict)?;
        let text = paragraph_text(paragraph);
        if text.len() > MAX_CARET_TEXT_BYTES {
            // Too long to edit. It is still read and painted.
            return Err(WebErrorCode::Limit);
        }
        // The paragraph is there, but could not be laid out. That is not the same as one that
        // is gone, for which the shell looks for another place.
        let spot = drawn.stand(focus).ok_or(WebErrorCode::Limit)?;
        let caret = drawn.caret(spot).ok_or(WebErrorCode::Limit)?;
        // Nor may it stand on the last line there is, when the text goes on to this place in
        // lines that are not laid out: what is typed would not be seen.
        let row = drawn.source(spot.row).ok_or(WebErrorCode::Limit)?;
        if letters_between(&text, drawn.line(&row).line.range.end, focus.byte) {
            return Err(WebErrorCode::Limit);
        }
        let (from, to) = if anchor.key() <= focus.key() {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        let blocks = match (focus.cell, self.doc().blocks.get(focus.block)) {
            (Some((row, col, _)), Some(Block::Table(rows))) => {
                let cell = rows.get(row).and_then(|row| row.get(col));
                cell.map_or(0, |cell| cell.paragraphs.len())
            }
            _ => self.doc().blocks.len(),
        };
        Ok(CaretView {
            cell: focus.cell_at(),
            caret: Caret {
                point: focus.point(),
                rtl: runs_rtl(paragraph, section_rtl(self.doc(), focus.block)),
                bounds: drawn.bounds(focus).unwrap_or(caret),
                caret,
                blocks: blocks.min(u32::MAX as usize) as u32,
                runs: mark_runs(paragraph),
                list: list_level(paragraph),
                text,
            },
            anchor: anchor.point(),
            trail: *trail,
            marks: if from.key() == to.key() {
                0
            } else {
                common_marks(&drawn.stretches(from, to))
            },
            rects: drawn.rects(from, to, band),
            look: self.paragraph_look(from, to),
        })
    }

    /// What the paragraphs from one place to another are set to. Nothing when there is a
    /// whole table between them.
    fn paragraph_look(&self, from: &Place, to: &Place) -> Option<ParagraphLook> {
        let doc = self.doc();
        let mark = paragraph_at(doc, to.block, to.cell).map_or(0, mark_len);
        let mut look: Option<ParagraphLook> = None;
        let mut add = |block: usize, paragraph: &Paragraph| {
            let bits = paragraph_bits(doc, paragraph, section_rtl(doc, block));
            look = Some(look.map_or(
                ParagraphLook {
                    any: bits,
                    all: bits,
                },
                |look| ParagraphLook {
                    any: look.any | bits,
                    all: look.all & bits,
                },
            ));
        };
        if let (Some((row, col, first)), Some((_, _, last))) = (from.cell, to.cell) {
            for at in first..=last_meant(first, last, to.byte, mark) {
                let paragraph = paragraph_at(doc, from.block, Some((row, col, at)))?;
                add(from.block, paragraph);
            }
            return look;
        }
        let last = last_meant(from.block, to.block, to.byte, mark);
        for (at, block) in (from.block..).zip(doc.blocks.get(from.block..=last)?) {
            match block {
                Block::Paragraph(paragraph) => add(at, paragraph),
                Block::Table(_) => return None,
                Block::Break => {}
            }
        }
        look
    }
}

/// Whether there are letters from the end of a line to a place behind it. Only a break, spaces
/// or a picture that floats can be there when the line is the one the place belongs to.
fn letters_between(text: &str, end: usize, place: usize) -> bool {
    let between = text.get(end..place).unwrap_or_default();
    between
        .chars()
        .any(|c| !c.is_whitespace() && !c.is_control() && c != '\u{fffc}')
}

/// The formatting that all of the selected text has.
fn common_marks(stretches: &[(&Paragraph, Range<usize>, Joint)]) -> u8 {
    let mut common = None;
    let mut list = 0;
    for (paragraph, range, _) in stretches {
        if list_level(paragraph).is_some() {
            list = marks::MARKER;
        }
        let mut start = 0;
        for run in mark_runs(paragraph) {
            let part = start..run.end as usize;
            start = part.end;
            if part.start < range.end && part.end > range.start && run.marks & marks::MARKER == 0 {
                common = Some(common.unwrap_or(marks::ALL) & run.marks);
            }
        }
    }
    (common.unwrap_or(0) & !(marks::OBJECT | marks::FIELD | marks::MARKER)) | list
}

impl NososAdapter {
    /// Answer a press or a key.
    pub(super) fn caret_view(
        &mut self,
        ask: &CaretRequest,
        fonts: &FontStore,
    ) -> Result<CaretView, WebErrorCode> {
        let clock = self.clock;
        let open = self.rich.as_mut().ok_or(WebErrorCode::Unsupported)?;
        if !open.editable {
            return Err(WebErrorCode::Unsupported);
        }
        if let CaretAsk::Compose {
            selection,
            text,
            caret,
        } = &ask.ask
        {
            let (anchor, focus) = open.chosen(ask.cell, *selection)?;
            let place = open.draft(anchor, focus, text, *caret as usize)?;
            open.reach(place.block, fonts, clock)?;
            let laid = open.laid(fonts, clock)?;
            let drawn = Drawn::new(open.doc(), &laid.layout);
            return open.view(&drawn, &Chosen::at(place), ask.band);
        }
        open.drop_draft();
        let started = clock();
        let open = &*open;
        // The rows a step can lead to have to be laid out.
        match &ask.ask {
            CaretAsk::Show(selection) => {
                let (anchor, focus) = open.chosen(ask.cell, *selection)?;
                open.reach(anchor.block, fonts, clock)?;
                open.reach(focus.block, fonts, clock)?;
            }
            CaretAsk::Changed(point) => {
                let (anchor, focus) = open.changed_place(ask.cell, *point)?;
                open.reach(anchor.block, fonts, clock)?;
                open.reach(focus.block, fonts, clock)?;
            }
            CaretAsk::Move {
                selection,
                motion: Motion::End | Motion::Start,
                ..
            } => {
                open.chosen(ask.cell, *selection)?;
                open.reach_all(fonts, clock)?;
            }
            CaretAsk::Move {
                selection, page, ..
            } => {
                let (_, focus) = open.chosen(ask.cell, *selection)?;
                open.reach(focus.block, fonts, clock)?;
                let far = {
                    let laid = open.laid(fonts, clock)?;
                    let row = laid
                        .layout
                        .find_line_for_cursor(focus.block, focus.cell, focus.byte);
                    row.map_or(0, |row| row.0)
                };
                let pages = *page as usize / 600 + 2;
                open.reach_page(far + pages, fonts, clock)?;
            }
            CaretAsk::Hit { point, .. } => open.reach_y(i64::from(point.y), fonts, clock)?,
            CaretAsk::All => open.reach_all(fonts, clock)?,
            CaretAsk::Compose { .. } | CaretAsk::Copy(_) => {}
        }
        let laid = open.laid(fonts, clock)?;
        let drawn = Drawn::new(open.doc(), &laid.layout);
        let nowhere = WebErrorCode::Unsupported;
        let chosen = match &ask.ask {
            CaretAsk::Show(selection) => {
                let (anchor, focus) = open.chosen(ask.cell, *selection)?;
                Chosen {
                    anchor,
                    focus,
                    trail: Trail::default(),
                }
            }
            CaretAsk::Changed(point) => {
                let (anchor, focus) = open.changed_place(ask.cell, *point)?;
                Chosen {
                    anchor,
                    focus,
                    trail: Trail::default(),
                }
            }
            CaretAsk::Hit { point, unit, base } => {
                let base = base.map(|base| open.chosen(ask.cell, base)).transpose()?;
                let drawn = Drawn::new(open.doc(), &laid.layout).growing(base.map(|b| b.0));
                let (spot, x) = drawn.hit(*point).ok_or(nowhere)?;
                let at = drawn.place(spot).ok_or(nowhere)?;
                let (start, end) = match unit {
                    Unit::Letter => (at, at),
                    _ => drawn.whole(at, spot, x, *unit).ok_or(nowhere)?,
                };
                let (anchor, focus) = match base {
                    None => (start, end),
                    // The selection holds what it began with and what the pointer is at.
                    Some((a, b)) => {
                        let (first, last) = if a.key() <= b.key() { (a, b) } else { (b, a) };
                        if start.key() < first.key() {
                            (last, start)
                        } else if end.key() > last.key() {
                            (first, end)
                        } else {
                            (first, last)
                        }
                    }
                };
                Chosen {
                    anchor,
                    focus,
                    trail: Trail::default(),
                }
            }
            CaretAsk::Move {
                selection,
                motion,
                extend,
                trail,
                page,
            } => {
                let selection = open.chosen(ask.cell, *selection)?;
                let drawn =
                    Drawn::new(open.doc(), &laid.layout).growing(extend.then_some(selection.0));
                drawn
                    .moved(selection, *motion, *extend, *trail, *page)
                    .ok_or(nowhere)?
            }
            CaretAsk::All => {
                let mut body = Drawn::new(open.doc(), &laid.layout);
                body.within = Within::Body;
                let ends = [false, true].map(|last| {
                    let row = body.end_row(last)?;
                    body.place(body.edge(row, last))
                });
                let [Some(anchor), Some(focus)] = ends else {
                    return Err(nowhere);
                };
                Chosen {
                    anchor,
                    focus,
                    trail: Trail::default(),
                }
            }
            CaretAsk::Compose { .. } | CaretAsk::Copy(_) => return Err(nowhere),
        };
        let view = open.view(&drawn, &chosen, ask.band)?;
        tracing::debug!(
            name: "nosos.caret",
            engine = "nosos",
            op_kind = "caret",
            direction = direction(view.caret.rtl),
            duration_bucket = crate::limits::duration_bucket(clock().saturating_sub(started)),
            outcome = "ok",
            "caret placed"
        );
        Ok(view)
    }

    /// The selected text: a line for each paragraph, and a tab between cells of a row.
    /// Marks of lists are not text, and objects have none.
    pub(super) fn selected_text(
        &mut self,
        cell: Option<CellAt>,
        selection: Selection,
        fonts: &FontStore,
    ) -> Result<String, WebErrorCode> {
        let clock = self.clock;
        let open = self.rich.as_mut().ok_or(WebErrorCode::Unsupported)?;
        open.drop_draft();
        let (anchor, focus) = open.chosen(cell, selection)?;
        let (from, to) = if anchor.key() <= focus.key() {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        let laid = open.laid(fonts, clock)?;
        let drawn = Drawn::new(open.doc(), &laid.layout);
        let mut out = String::new();
        for (index, (paragraph, range, joint)) in
            drawn.stretches(&from, &to).into_iter().enumerate()
        {
            if index > 0 {
                out.push(if joint == Joint::Column { '\t' } else { '\n' });
            }
            let text = paragraph_text(paragraph);
            let part = text.get(range).unwrap_or_default();
            out.extend(part.chars().filter(|c| *c != '\u{fffc}'));
        }
        Ok(out)
    }
}

impl Open {
    /// Lay out as far as a block.
    pub(super) fn reach(
        &self,
        block: usize,
        fonts: &FontStore,
        clock: fn() -> u64,
    ) -> Result<(), WebErrorCode> {
        self.laid_to(fonts, clock, |layout, doc| {
            // One more block, for a line that the next key goes to.
            layout.ensure_block(doc, block + 1).map(|_| ())
        })
    }

    pub(super) fn reach_page(
        &self,
        page: usize,
        fonts: &FontStore,
        clock: fn() -> u64,
    ) -> Result<(), WebErrorCode> {
        self.laid_to(fonts, clock, |layout, doc| {
            layout.ensure_page(doc, page).map(|_| ())
        })
    }

    pub(super) fn reach_all(
        &self,
        fonts: &FontStore,
        clock: fn() -> u64,
    ) -> Result<(), WebErrorCode> {
        self.laid_to(fonts, clock, |layout, doc| layout.ensure_all(doc))
    }

    /// Lay out as far down as a height of the document, and the page after it.
    pub(super) fn reach_y(
        &self,
        y: i64,
        fonts: &FontStore,
        clock: fn() -> u64,
    ) -> Result<(), WebErrorCode> {
        self.laid_to(fonts, clock, |layout, doc| {
            let mut top = 0;
            let mut page = 0;
            loop {
                if !layout.ensure_page(doc, page)? {
                    return Ok(());
                }
                if top > y {
                    return Ok(());
                }
                let height = layout.pages()[page].height;
                top += (height * PX_PER_PT).ceil() as i64 + PAGE_GAP;
                page += 1;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::letters_between;

    #[test]
    fn a_line_is_the_one_of_a_place_when_no_letters_are_between() {
        let text = "one \u{fffc}\u{c}two";
        for (end, place, letters) in [
            (3, 3, false),
            (3, 8, false),
            (3, 9, true),
            (8, 11, true),
            (11, 3, false),
        ] {
            assert_eq!(letters_between(text, end, place), letters, "{end} {place}");
        }
    }
}
