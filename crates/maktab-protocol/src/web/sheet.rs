//! Bounded wire types for the Jadawel virtual grid, browser clocks and formula bar.
//!
//! These types travel inside the S01-02 [`super::frame::Envelope`] on fresh tags
//! (`Command::Grid = 7`, `Request::Sheet = 16`, `Reply::Sheet = 14`) without altering
//! any shipped wire tag. Every collection length, coordinate, string length, zoom
//! factor and calendar date is validated during decoding so untrusted headers cannot
//! allocate or overflow on `wasm32`.

use super::frame::{Reader, Writer, MAX_COMMAND_TEXT_BYTES};
use super::{LocalFormat, WebErrorCode};
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum sheets reported in one workbook summary.
pub const MAX_SHEETS_SUMMARY: usize = 256;

/// Maximum UTF-8 bytes in one worksheet tab name.
pub const MAX_SHEET_NAME_BYTES: usize = 128;

/// Maximum cell summaries carried in one virtualized viewport [`GridPatch`].
/// Covers the visible viewport plus two rows/columns of overscan per side plus the active cell.
pub const MAX_GRID_PATCH_CELLS: usize = 1024;

/// Maximum UTF-8 bytes in one cell summary display string.
pub const MAX_CELL_SUMMARY_TEXT_BYTES: usize = 512;

/// Maximum UTF-8 bytes of a function or a name in a [`StaleReason`].
pub const MAX_STALE_NAME_BYTES: usize = 128;

/// Maximum UTF-8 bytes in one raw cell input/formula string carried on the wire.
pub const MAX_FORMULA_INPUT_BYTES: usize = MAX_COMMAND_TEXT_BYTES;

/// Maximum Excel row index (0-based; 1,048,576 rows).
pub const MAX_GRID_ROWS: u32 = 1_048_576;

/// Maximum Excel column index (0-based; 16,384 columns).
pub const MAX_GRID_COLS: u32 = 16_384;

/// Minimum allowed zoom in 16.16 fixed point (0.25x).
pub const MIN_GRID_ZOOM_Q: u32 = 1 << 14;

/// Maximum allowed zoom in 16.16 fixed point (4.0x).
pub const MAX_GRID_ZOOM_Q: u32 = 4 << 16;

/// Validated Gregorian civil calendar date carried in journaled spreadsheet operations.
///
/// Monotonic timestamps are never persisted across workers; only the local civil date
/// is journaled so replay across midnight reproduces `TODAY()` and `HIJRI.TODAY()`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CivilDate {
    /// Construct a validated Gregorian calendar date.
    pub const fn new(year: i32, month: u8, day: u8) -> Result<Self, WebErrorCode> {
        let date = Self { year, month, day };
        if date.is_valid() {
            Ok(date)
        } else {
            Err(WebErrorCode::BadFrame)
        }
    }

    /// True iff `(year, month, day)` is a valid Gregorian calendar date.
    pub const fn is_valid(self) -> bool {
        if self.year < 1 || self.year > 9999 || self.month < 1 || self.month > 12 || self.day < 1 {
            return false;
        }
        let max_day = match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                let leap = (self.year % 4 == 0 && self.year % 100 != 0) || (self.year % 400 == 0);
                if leap {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        };
        self.day <= max_day
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.i32(self.year);
        w.u8(self.month);
        w.u8(self.day);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let date = Self {
            year: r.i32()?,
            month: r.u8()?,
            day: r.u8()?,
        };
        if !date.is_valid() {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(date)
    }
}

/// Stable session-scoped worksheet identifier mapped to an engine sheet index.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SheetId(pub u32);

/// Stable session-scoped row identifier mapped to an engine 0-based row index.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RowId(pub u32);

/// Stable session-scoped column identifier mapped to an engine 0-based column index.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ColId(pub u32);

/// Session-addressed cell coordinate.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CellRef {
    pub sheet: SheetId,
    pub row: RowId,
    pub col: ColId,
}

impl CellRef {
    pub const fn new(sheet: u32, row: u32, col: u32) -> Self {
        Self {
            sheet: SheetId(sheet),
            row: RowId(row),
            col: ColId(col),
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.sheet.0);
        w.u32(self.row.0);
        w.u32(self.col.0);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            sheet: SheetId(r.u32()?),
            row: RowId(r.u32()?),
            col: ColId(r.u32()?),
        })
    }
}

/// Inclusive row/column span of a merged cell anchor.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CellSpan {
    pub row_span: u32,
    pub col_span: u32,
}

impl CellSpan {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.row_span);
        w.u32(self.col_span);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let span = Self {
            row_span: r.u32()?,
            col_span: r.u32()?,
        };
        if span.row_span == 0 || span.col_span == 0 {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(span)
    }
}

/// Why a result may be out of date. The names come from the file, so they are for the user
/// only and never for telemetry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StaleReason {
    /// The formula needs a function that is not known here.
    Function(String),
    /// It needs a name that is not known here.
    Name(String),
    /// It reads another workbook.
    OtherFile,
    /// It takes more work or time than there is.
    TooLarge,
    /// Something else in it cannot be worked out, or must not be told.
    Formula,
    /// It reads this cell, which has no new result.
    Reads(CellRef),
}

impl StaleReason {
    fn write(this: &Option<Self>, w: &mut Writer) {
        let Some(reason) = this else {
            return w.u8(0);
        };
        match reason {
            Self::Function(name) => {
                w.u8(1);
                w.str(name);
            }
            Self::Name(name) => {
                w.u8(2);
                w.str(name);
            }
            Self::OtherFile => w.u8(3),
            Self::TooLarge => w.u8(4),
            Self::Formula => w.u8(5),
            Self::Reads(at) => {
                w.u8(6);
                at.write(w);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Option<Self>, WebErrorCode> {
        Ok(Some(match r.u8()? {
            0 => return Ok(None),
            1 => Self::Function(r.string(MAX_STALE_NAME_BYTES)?),
            2 => Self::Name(r.string(MAX_STALE_NAME_BYTES)?),
            3 => Self::OtherFile,
            4 => Self::TooLarge,
            5 => Self::Formula,
            6 => Self::Reads(CellRef::read(r)?),
            _ => return Err(WebErrorCode::BadFrame),
        }))
    }
}

/// Provenance of a cell's displayed value so cached, calculated, unsupported, circular,
/// limit-exhausted and out-of-date values remain visually and programmatically
/// distinguishable.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CellValueState {
    #[default]
    Literal,
    Calculated,
    Cached,
    Unsupported,
    Circular,
    Limit,
    Error,
    /// Something that the result depends on has changed, and there is no new result.
    Stale,
}

impl CellValueState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::Calculated => "calculated",
            Self::Cached => "cached",
            Self::Unsupported => "unsupported",
            Self::Circular => "circular",
            Self::Limit => "limit",
            Self::Error => "error",
            Self::Stale => "stale",
        }
    }

    fn wire(self) -> u8 {
        match self {
            Self::Literal => 0,
            Self::Calculated => 1,
            Self::Cached => 2,
            Self::Unsupported => 3,
            Self::Circular => 4,
            Self::Limit => 5,
            Self::Error => 6,
            Self::Stale => 7,
        }
    }

    fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        Ok(match tag {
            0 => Self::Literal,
            1 => Self::Calculated,
            2 => Self::Cached,
            3 => Self::Unsupported,
            4 => Self::Circular,
            5 => Self::Limit,
            6 => Self::Error,
            7 => Self::Stale,
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Summary of the most recent recalculation status for the workbook.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct RecalcStatus {
    pub evaluated: u32,
    pub circular: u32,
    pub unsupported: u32,
    pub timed_out: bool,
    pub incomplete: bool,
    /// True when the workbook was loaded cache-first and no recalculation pass has run yet.
    pub cache_only: bool,
    /// Some results in the workbook may be out of date. This can be so right after opening,
    /// when a saved file says it, and then nothing is `incomplete`.
    pub stale: bool,
}

impl RecalcStatus {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.evaluated);
        w.u32(self.circular);
        w.u32(self.unsupported);
        w.bool(self.timed_out);
        w.bool(self.incomplete);
        w.bool(self.cache_only);
        w.bool(self.stale);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            evaluated: r.u32()?,
            circular: r.u32()?,
            unsupported: r.u32()?,
            timed_out: r.bool()?,
            incomplete: r.bool()?,
            cache_only: r.bool()?,
            stale: r.bool()?,
        })
    }
}

/// Allowlisted telemetry cache state for `grid.open` and `formula.recalc`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SheetCacheState {
    CacheOnly,
    Fresh,
    Incomplete,
    Stale,
}

impl SheetCacheState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CacheOnly => "cache_only",
            Self::Fresh => "fresh",
            Self::Incomplete => "incomplete",
            Self::Stale => "stale",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "cache_only" => Some(Self::CacheOnly),
            "fresh" => Some(Self::Fresh),
            "incomplete" => Some(Self::Incomplete),
            "stale" => Some(Self::Stale),
            _ => None,
        }
    }
}

/// Allowlisted telemetry deadline outcome for `formula.recalc`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeadlineOutcome {
    Ok,
    TimedOut,
    StepLimit,
    ClockInvalid,
}

impl DeadlineOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::TimedOut => "timed_out",
            Self::StepLimit => "step_limit",
            Self::ClockInvalid => "clock_invalid",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "ok" => Some(Self::Ok),
            "timed_out" => Some(Self::TimedOut),
            "step_limit" => Some(Self::StepLimit),
            "clock_invalid" => Some(Self::ClockInvalid),
            _ => None,
        }
    }
}

/// Allowlisted telemetry export mode for `sheet.export`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SheetExportMode {
    Unchanged,
    Xlsx,
    Delimited,
    Refused,
}

impl SheetExportMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Xlsx => "xlsx",
            Self::Delimited => "delimited",
            Self::Refused => "refused",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "unchanged" => Some(Self::Unchanged),
            "xlsx" => Some(Self::Xlsx),
            "delimited" => Some(Self::Delimited),
            "refused" => Some(Self::Refused),
            _ => None,
        }
    }
}

/// Allowlisted telemetry fault kind for `clock.invalid`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ClockFaultKind {
    NonFinite,
    Regressed,
    InvalidDate,
    Unavailable,
}

impl ClockFaultKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NonFinite => "non_finite",
            Self::Regressed => "regressed",
            Self::InvalidDate => "invalid_date",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "non_finite" => Some(Self::NonFinite),
            "regressed" => Some(Self::Regressed),
            "invalid_date" => Some(Self::InvalidDate),
            "unavailable" => Some(Self::Unavailable),
            _ => None,
        }
    }
}

/// Logical navigation direction for whole-sheet `Ctrl+Arrow` / `End+Arrow` edge search.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GridNavDirection {
    Up,
    Down,
    Left,
    Right,
}

impl GridNavDirection {
    fn wire(self) -> u8 {
        match self {
            Self::Up => 0,
            Self::Down => 1,
            Self::Left => 2,
            Self::Right => 3,
        }
    }

    fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        match tag {
            0 => Ok(Self::Up),
            1 => Ok(Self::Down),
            2 => Ok(Self::Left),
            3 => Ok(Self::Right),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Direction for a batched range fill (`Ctrl+D` / `Ctrl+R`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GridFillDirection {
    Down,
    Right,
}

impl GridFillDirection {
    fn wire(self) -> u8 {
        match self {
            Self::Down => 0,
            Self::Right => 1,
        }
    }

    fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        match tag {
            0 => Ok(Self::Down),
            1 => Ok(Self::Right),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Maximum number of actual fields in a pasted block, including empty fields.
pub const MAX_PASTED_CELLS: usize = 100_000;

/// A field borrowed from the clipboard. Checking the shape of a block needs no allocations.
pub struct PasteCell<'a> {
    pub row: u32,
    pub col: u32,
    text: &'a str,
    quoted: bool,
}

impl PasteCell<'_> {
    /// Decode the field as plain text. A quoted field can contain tabs and newlines.
    pub fn value(&self) -> String {
        if self.quoted {
            self.text.replace("\"\"", "\"")
        } else {
            self.text.chars().filter(|c| !c.is_control()).collect()
        }
    }
}

/// Parse spreadsheet TSV in logical order. A final line break terminates the last row.
/// A malformed opening quote is ordinary text, as in the single-field fallback.
pub fn paste_cells(text: &str) -> impl Iterator<Item = PasteCell<'_>> {
    let mut rest = text;
    let mut more = !text.is_empty();
    let (mut row, mut col) = (0, 0);
    core::iter::from_fn(move || {
        if !more {
            return None;
        }
        let mut quoted = false;
        let mut field = rest;
        if let Some(body) = rest.strip_prefix('"') {
            let mut tail = body;
            while let Some((_, after)) = tail.split_once('"') {
                if let Some(next) = after.strip_prefix('"') {
                    tail = next;
                } else {
                    if after.is_empty() || after.starts_with(['\t', '\r', '\n']) {
                        field = &body[..body.len() - after.len() - 1];
                        rest = after;
                        quoted = true;
                    }
                    break;
                }
            }
        }
        if !quoted {
            let end = rest.find(['\t', '\r', '\n']).unwrap_or(rest.len());
            (field, rest) = rest.split_at(end);
        }
        let cell = PasteCell {
            row,
            col,
            text: field,
            quoted,
        };
        if let Some(next) = rest.strip_prefix('\t') {
            rest = next;
            col += 1;
        } else {
            rest = rest
                .strip_prefix("\r\n")
                .or_else(|| rest.get(1..))
                .unwrap_or_default();
            more = !rest.is_empty();
            row += 1;
            col = 0;
        }
        Some(cell)
    })
}

/// Validate the complete block before accepting a journal entry. Ragged rows leave
/// missing fields alone, but even their longest row must fit at the destination.
pub fn paste_range(at: CellRef, text: &str) -> Result<GridRange, WebErrorCode> {
    if text.is_empty() || at.sheet.0 == 0 || at.sheet.0 as usize > MAX_SHEETS_SUMMARY {
        return Err(WebErrorCode::BadFrame);
    }
    if text.len() > MAX_COMMAND_TEXT_BYTES || at.row.0 >= MAX_GRID_ROWS || at.col.0 >= MAX_GRID_COLS
    {
        return Err(WebErrorCode::Limit);
    }
    let mut range = GridRange::spanning((at.row.0, at.col.0), (at.row.0, at.col.0));
    for (i, cell) in paste_cells(text).enumerate() {
        if i >= MAX_PASTED_CELLS
            || cell.row >= MAX_GRID_ROWS - at.row.0
            || cell.col >= MAX_GRID_COLS - at.col.0
        {
            return Err(WebErrorCode::Limit);
        }
        range.end_row = at.row.0 + cell.row;
        range.end_col = range.end_col.max(at.col.0 + cell.col);
    }
    Ok(range)
}

/// A bounded, inclusive source for a clipboard read, workbook move or table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SheetRange {
    pub sheet: SheetId,
    pub range: GridRange,
}

impl SheetRange {
    pub fn is_valid(self) -> bool {
        let r = self.range;
        (1..=MAX_SHEETS_SUMMARY as u32).contains(&self.sheet.0)
            && r.start_row <= r.end_row
            && r.end_row < MAX_GRID_ROWS
            && r.start_col <= r.end_col
            && r.end_col < MAX_GRID_COLS
            && u64::from(r.end_row - r.start_row + 1) * u64::from(r.end_col - r.start_col + 1)
                <= MAX_PASTED_CELLS as u64
    }

    pub fn destination(self, at: CellRef) -> Option<Self> {
        if !self.is_valid() {
            return None;
        }
        let range = GridRange {
            start_row: at.row.0,
            start_col: at.col.0,
            end_row: at
                .row
                .0
                .checked_add(self.range.end_row - self.range.start_row)?,
            end_col: at
                .col
                .0
                .checked_add(self.range.end_col - self.range.start_col)?,
        };
        let dest = Self {
            sheet: at.sheet,
            range,
        };
        dest.is_valid().then_some(dest)
    }

    fn write(self, w: &mut Writer) {
        w.u32(self.sheet.0);
        self.range.write(w);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let source = Self {
            sheet: SheetId(r.u32()?),
            range: GridRange::read(r)?,
        };
        source
            .is_valid()
            .then_some(source)
            .ok_or(WebErrorCode::Limit)
    }
}

/// Journaled spreadsheet mutations carried in [`super::frame::Command::Grid`] (wire tag `7`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GridEdit {
    /// Set raw cell input (literal or formula) and recalculate on the carried civil date.
    SetInput {
        at: CellRef,
        raw: String,
        date: CivilDate,
    },
    /// Untrusted clipboard TSV, one journal entry and one civil date for the whole block.
    Paste {
        at: CellRef,
        text: String,
        date: CivilDate,
    },
    /// Move the original cells, never reconstructed clipboard values.
    MoveRange {
        source: SheetRange,
        at: CellRef,
        before: [u8; 32],
        date: CivilDate,
    },
    /// Make a regular worksheet table of the range confirmed in this workbook.
    CreateTable {
        source: SheetRange,
        header_row: bool,
        before: [u8; 32],
        date: CivilDate,
    },
    /// Explicitly recalculate all formulas in the workbook on the carried civil date.
    Recalculate { date: CivilDate },
    /// Undo the previous spreadsheet mutation.
    Undo,
    /// Redo the previously undone mutation, optionally carrying a civil date when recalculating.
    Redo { date: Option<CivilDate> },
    /// Clear a rectangular cell range (Delete key) and recalculate on the carried civil date.
    ClearRange {
        sheet: SheetId,
        start_row: RowId,
        start_col: ColId,
        end_row: RowId,
        end_col: ColId,
        date: CivilDate,
    },
    /// Fill an inclusive rectangular selection down (`Ctrl+D`) or right (`Ctrl+R`) matching Excel:
    /// each column fills from its own top cell (or single selected row from the row above), and
    /// each row fills from its own left cell (or single selected column from the column left).
    FillRange {
        sheet: SheetId,
        start_row: RowId,
        start_col: ColId,
        end_row: RowId,
        end_col: ColId,
        direction: GridFillDirection,
        date: CivilDate,
    },
}

impl GridEdit {
    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::SetInput { raw, date, .. } => {
                raw.len() <= MAX_FORMULA_INPUT_BYTES && date.is_valid()
            }
            Self::Paste { at, text, date } => date.is_valid() && paste_range(*at, text).is_ok(),
            Self::MoveRange {
                source, at, date, ..
            } => date.is_valid() && source.destination(*at).is_some(),
            Self::CreateTable { source, date, .. } => date.is_valid() && source.is_valid(),
            Self::Recalculate { date } => date.is_valid(),
            Self::Undo => true,
            Self::Redo { date } => date.is_none_or(CivilDate::is_valid),
            Self::ClearRange { date, .. } | Self::FillRange { date, .. } => date.is_valid(),
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::SetInput { at, raw, date } => {
                w.u8(1);
                at.write(w);
                w.str(raw);
                date.write(w);
            }
            Self::Paste { at, text, date } => {
                w.u8(7);
                at.write(w);
                w.str(text);
                date.write(w);
            }
            Self::MoveRange {
                source,
                at,
                before,
                date,
            } => {
                w.u8(8);
                source.write(w);
                at.write(w);
                w.raw(before);
                date.write(w);
            }
            Self::CreateTable {
                source,
                header_row,
                before,
                date,
            } => {
                w.u8(9);
                source.write(w);
                w.bool(*header_row);
                w.raw(before);
                date.write(w);
            }
            Self::Recalculate { date } => {
                w.u8(2);
                date.write(w);
            }
            Self::Undo => w.u8(3),
            Self::Redo { date } => {
                w.u8(4);
                w.bool(date.is_some());
                if let Some(d) = date {
                    d.write(w);
                }
            }
            Self::ClearRange {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
                date,
            } => {
                w.u8(5);
                w.u32(sheet.0);
                w.u32(start_row.0);
                w.u32(start_col.0);
                w.u32(end_row.0);
                w.u32(end_col.0);
                date.write(w);
            }
            Self::FillRange {
                sheet,
                start_row,
                start_col,
                end_row,
                end_col,
                direction,
                date,
            } => {
                w.u8(6);
                w.u32(sheet.0);
                w.u32(start_row.0);
                w.u32(start_col.0);
                w.u32(end_row.0);
                w.u32(end_col.0);
                w.u8(direction.wire());
                date.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::SetInput {
                at: CellRef::read(r)?,
                raw: r.string(MAX_FORMULA_INPUT_BYTES)?,
                date: CivilDate::read(r)?,
            },
            7 => {
                let at = CellRef::read(r)?;
                let text = r.string(MAX_COMMAND_TEXT_BYTES)?;
                let date = CivilDate::read(r)?;
                paste_range(at, &text)?;
                Self::Paste { at, text, date }
            }
            8 => {
                let source = SheetRange::read(r)?;
                let at = CellRef::read(r)?;
                source.destination(at).ok_or(WebErrorCode::Limit)?;
                Self::MoveRange {
                    source,
                    at,
                    before: r.array()?,
                    date: CivilDate::read(r)?,
                }
            }
            9 => Self::CreateTable {
                source: SheetRange::read(r)?,
                header_row: r.bool()?,
                before: r.array()?,
                date: CivilDate::read(r)?,
            },
            2 => Self::Recalculate {
                date: CivilDate::read(r)?,
            },
            3 => Self::Undo,
            4 => {
                let has_date = r.bool()?;
                let date = if has_date {
                    Some(CivilDate::read(r)?)
                } else {
                    None
                };
                Self::Redo { date }
            }
            5 => Self::ClearRange {
                sheet: SheetId(r.u32()?),
                start_row: RowId(r.u32()?),
                start_col: ColId(r.u32()?),
                end_row: RowId(r.u32()?),
                end_col: ColId(r.u32()?),
                date: CivilDate::read(r)?,
            },
            6 => Self::FillRange {
                sheet: SheetId(r.u32()?),
                start_row: RowId(r.u32()?),
                start_col: ColId(r.u32()?),
                end_row: RowId(r.u32()?),
                end_col: ColId(r.u32()?),
                direction: GridFillDirection::from_wire(r.u8()?)?,
                date: CivilDate::read(r)?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Logical viewport state sent to the Jadawel worker for synchronized paint + semantic projection.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GridViewport {
    pub sheet: SheetId,
    /// Positive logical horizontal scroll offset (RTL browser scroll normalized before sending).
    pub scroll_x: u32,
    /// Positive logical vertical scroll offset.
    pub scroll_y: u32,
    pub width_px: u32,
    pub height_px: u32,
    /// 16.16 fixed-point zoom (`0.25..=4.0`).
    pub zoom_q: u32,
    pub active_row: RowId,
    pub active_col: ColId,
    pub sel_anchor_row: u32,
    pub sel_anchor_col: u32,
    pub sel_focus_row: u32,
    pub sel_focus_col: u32,
    pub dark: bool,
    /// The language of the app, for what stands in the place of a picture.
    pub arabic: bool,
    /// Client session/recovery epoch paired with `nav_seq` so resets after open or worker
    /// recovery are distinguishable from stale replies.
    pub nav_epoch: u32,
    /// Monotonic client navigation sequence echoed on the resulting [`GridPatch`] so late
    /// replies cannot overwrite a newer local active cell.
    pub nav_seq: u64,
}

impl GridViewport {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.sheet.0);
        w.u32(self.scroll_x);
        w.u32(self.scroll_y);
        w.u32(self.width_px);
        w.u32(self.height_px);
        w.u32(self.zoom_q);
        w.u32(self.active_row.0);
        w.u32(self.active_col.0);
        w.u32(self.sel_anchor_row);
        w.u32(self.sel_anchor_col);
        w.u32(self.sel_focus_row);
        w.u32(self.sel_focus_col);
        w.bool(self.dark);
        w.bool(self.arabic);
        w.u32(self.nav_epoch);
        w.u64(self.nav_seq);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let vp = Self {
            sheet: SheetId(r.u32()?),
            scroll_x: r.u32()?,
            scroll_y: r.u32()?,
            width_px: r.u32()?,
            height_px: r.u32()?,
            zoom_q: r.u32()?,
            active_row: RowId(r.u32()?),
            active_col: ColId(r.u32()?),
            sel_anchor_row: r.u32()?,
            sel_anchor_col: r.u32()?,
            sel_focus_row: r.u32()?,
            sel_focus_col: r.u32()?,
            dark: r.bool()?,
            arabic: r.bool()?,
            nav_epoch: r.u32()?,
            nav_seq: r.u64()?,
        };
        if vp.width_px == 0
            || vp.height_px == 0
            || vp.zoom_q < MIN_GRID_ZOOM_Q
            || vp.zoom_q > MAX_GRID_ZOOM_Q
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(vp)
    }
}

/// Non-mutating spreadsheet requests carried in [`super::frame::Request::Sheet`] (wire tag `16`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetRequest {
    /// Inspect open workbook metadata, sheet list, limits and recalculation status.
    Inspect,
    /// Configure the active viewport (sheet, scroll, zoom, selection) and retrieve a bounded
    /// [`GridPatch`] covering the visible area plus 2 rows/cols of overscan and the active cell.
    SyncViewport(GridViewport),
    /// Hit-test CSS viewport coordinates `(x_px, y_px)` using the exact same layout geometry.
    HitTest {
        viewport: GridViewport,
        x_px: i32,
        y_px: i32,
    },
    /// Query raw input, display text, merge span and protection status for one cell.
    CellDetail { at: CellRef },
    /// Complete formatted values only, in logical order. Never a truncated viewport.
    Clipboard { source: SheetRange, cut: bool },
    /// Explicitly export a single sheet as delimited text (CSV/TSV) with formula neutralization.
    ExportDelimited { sheet: SheetId, delimiter: u8 },
    /// Find the Excel data-region edge over the entire sheet (`Ctrl+Arrow` / `End+Arrow` /
    /// `Ctrl+Shift+Arrow`), including populated cells beyond the currently visible viewport.
    FindEdge {
        sheet: SheetId,
        from_row: RowId,
        from_col: ColId,
        direction: GridNavDirection,
        extend: bool,
        nav_epoch: u32,
        nav_seq: u64,
    },
    /// Move the far end of the selection one step (`Shift+Arrow`) past whole merged cells,
    /// which may be off screen. Answered with [`SheetReply::Edge`].
    ExtendSelection {
        sheet: SheetId,
        anchor_row: RowId,
        anchor_col: ColId,
        from_row: RowId,
        from_col: ColId,
        direction: GridNavDirection,
        nav_epoch: u32,
        nav_seq: u64,
    },
}

impl SheetRequest {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Inspect => w.u8(1),
            Self::SyncViewport(vp) => {
                w.u8(2);
                vp.write(w);
            }
            Self::HitTest {
                viewport,
                x_px,
                y_px,
            } => {
                w.u8(3);
                viewport.write(w);
                w.i32(*x_px);
                w.i32(*y_px);
            }
            Self::CellDetail { at } => {
                w.u8(4);
                at.write(w);
            }
            Self::Clipboard { source, cut } => {
                w.u8(8);
                source.write(w);
                w.bool(*cut);
            }
            Self::ExportDelimited { sheet, delimiter } => {
                w.u8(5);
                w.u32(sheet.0);
                w.u8(*delimiter);
            }
            Self::FindEdge {
                sheet,
                from_row,
                from_col,
                direction,
                extend,
                nav_epoch,
                nav_seq,
            } => {
                w.u8(6);
                w.u32(sheet.0);
                w.u32(from_row.0);
                w.u32(from_col.0);
                w.u8(direction.wire());
                w.bool(*extend);
                w.u32(*nav_epoch);
                w.u64(*nav_seq);
            }
            Self::ExtendSelection {
                sheet,
                anchor_row,
                anchor_col,
                from_row,
                from_col,
                direction,
                nav_epoch,
                nav_seq,
            } => {
                w.u8(7);
                w.u32(sheet.0);
                w.u32(anchor_row.0);
                w.u32(anchor_col.0);
                w.u32(from_row.0);
                w.u32(from_col.0);
                w.u8(direction.wire());
                w.u32(*nav_epoch);
                w.u64(*nav_seq);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Inspect,
            2 => Self::SyncViewport(GridViewport::read(r)?),
            3 => Self::HitTest {
                viewport: GridViewport::read(r)?,
                x_px: r.i32()?,
                y_px: r.i32()?,
            },
            4 => Self::CellDetail {
                at: CellRef::read(r)?,
            },
            5 => {
                let sheet = SheetId(r.u32()?);
                let delimiter = r.u8()?;
                if !matches!(delimiter, b',' | b'\t' | b';') {
                    return Err(WebErrorCode::BadFrame);
                }
                Self::ExportDelimited { sheet, delimiter }
            }
            8 => Self::Clipboard {
                source: SheetRange::read(r)?,
                cut: r.bool()?,
            },
            6 => Self::FindEdge {
                sheet: SheetId(r.u32()?),
                from_row: RowId(r.u32()?),
                from_col: ColId(r.u32()?),
                direction: GridNavDirection::from_wire(r.u8()?)?,
                extend: r.bool()?,
                nav_epoch: r.u32()?,
                nav_seq: r.u64()?,
            },
            7 => Self::ExtendSelection {
                sheet: SheetId(r.u32()?),
                anchor_row: RowId(r.u32()?),
                anchor_col: ColId(r.u32()?),
                from_row: RowId(r.u32()?),
                from_col: ColId(r.u32()?),
                direction: GridNavDirection::from_wire(r.u8()?)?,
                nav_epoch: r.u32()?,
                nav_seq: r.u64()?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Metadata summary for one worksheet tab.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SheetTabSummary {
    pub id: SheetId,
    pub index: u32,
    pub name: String,
    pub rtl: bool,
    pub protected: bool,
    pub truncated: bool,
    pub frozen_rows: u32,
    pub frozen_cols: u32,
    pub row_count: u32,
    pub col_count: u32,
    pub total_width_px: u32,
    pub total_height_px: u32,
    pub header_col_width: u16,
    pub header_row_height: u16,
}

impl SheetTabSummary {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.id.0);
        w.u32(self.index);
        w.str(&self.name);
        w.bool(self.rtl);
        w.bool(self.protected);
        w.bool(self.truncated);
        w.u32(self.frozen_rows);
        w.u32(self.frozen_cols);
        w.u32(self.row_count);
        w.u32(self.col_count);
        w.u32(self.total_width_px);
        w.u32(self.total_height_px);
        w.u16(self.header_col_width);
        w.u16(self.header_row_height);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            id: SheetId(r.u32()?),
            index: r.u32()?,
            name: r.string(MAX_SHEET_NAME_BYTES)?,
            rtl: r.bool()?,
            protected: r.bool()?,
            truncated: r.bool()?,
            frozen_rows: r.u32()?,
            frozen_cols: r.u32()?,
            row_count: r.u32()?,
            col_count: r.u32()?,
            total_width_px: r.u32()?,
            total_height_px: r.u32()?,
            header_col_width: r.u16()?,
            header_row_height: r.u16()?,
        })
    }
}

/// Workbook-level summary returned by [`SheetRequest::Inspect`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkbookSummary {
    pub sheets: Vec<SheetTabSummary>,
    pub active_sheet: SheetId,
    pub editable: bool,
    pub truncated: bool,
    pub date_1904: bool,
    pub has_external_refs: bool,
    /// The worker revision differs from the original, including after Undo.
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub source_format: LocalFormat,
    pub recalc: RecalcStatus,
    pub fingerprint: [u8; 32],
}

impl WorkbookSummary {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u16(self.sheets.len().min(MAX_SHEETS_SUMMARY) as u16);
        for sheet in self.sheets.iter().take(MAX_SHEETS_SUMMARY) {
            sheet.write(w);
        }
        w.u32(self.active_sheet.0);
        w.bool(self.editable);
        w.bool(self.truncated);
        w.bool(self.date_1904);
        w.bool(self.has_external_refs);
        w.bool(self.dirty);
        w.bool(self.can_undo);
        w.bool(self.can_redo);
        w.u8(super::frame::format_tag_pub(self.source_format));
        self.recalc.write(w);
        w.raw(&self.fingerprint);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let count = r.u16()? as usize;
        if count > MAX_SHEETS_SUMMARY {
            return Err(WebErrorCode::Limit);
        }
        let mut sheets = Vec::with_capacity(count);
        for _ in 0..count {
            sheets.push(SheetTabSummary::read(r)?);
        }
        Ok(Self {
            sheets,
            active_sheet: SheetId(r.u32()?),
            editable: r.bool()?,
            truncated: r.bool()?,
            date_1904: r.bool()?,
            has_external_refs: r.bool()?,
            dirty: r.bool()?,
            can_undo: r.bool()?,
            can_redo: r.bool()?,
            source_format: super::frame::format_from_pub(r.u8()?)?,
            recalc: RecalcStatus::read(r)?,
            fingerprint: r.array()?,
        })
    }
}

/// One projected cell in the virtualized accessible grid DOM.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellSummary {
    pub at: CellRef,
    /// 0-based engine row index for one-based `aria-rowindex` (`row_index + 1`).
    pub row_index: u32,
    /// 0-based engine column index for one-based `aria-colindex` (`col_index + 1`).
    pub col_index: u32,
    pub display: String,
    pub is_formula: bool,
    pub state: CellValueState,
    pub rtl: bool,
    pub merge: Option<CellSpan>,
}

impl CellSummary {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.at.write(w);
        w.u32(self.row_index);
        w.u32(self.col_index);
        w.str(&self.display);
        w.bool(self.is_formula);
        w.u8(self.state.wire());
        w.bool(self.rtl);
        w.bool(self.merge.is_some());
        if let Some(span) = &self.merge {
            span.write(w);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let at = CellRef::read(r)?;
        let row_index = r.u32()?;
        let col_index = r.u32()?;
        let display = r.string(MAX_CELL_SUMMARY_TEXT_BYTES)?;
        let is_formula = r.bool()?;
        let state = CellValueState::from_wire(r.u8()?)?;
        let rtl = r.bool()?;
        let has_merge = r.bool()?;
        let merge = if has_merge {
            Some(CellSpan::read(r)?)
        } else {
            None
        };
        Ok(Self {
            at,
            row_index,
            col_index,
            display,
            is_formula,
            state,
            rtl,
            merge,
        })
    }
}

/// Bounded virtualized grid patch covering the visible viewport plus overscan and active cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GridPatch {
    pub sheet: SheetId,
    pub rtl: bool,
    pub protected: bool,
    pub active: CellRef,
    pub active_row_index: u32,
    pub active_col_index: u32,
    pub active_raw: String,
    pub active_display: String,
    pub active_is_formula: bool,
    pub active_state: CellValueState,
    /// Why the active cell is [`CellValueState::Stale`].
    pub active_stale: Option<StaleReason>,
    pub active_merge: Option<CellSpan>,
    pub visible_row_start: u32,
    pub visible_row_end: u32,
    pub visible_col_start: u32,
    pub visible_col_end: u32,
    pub frozen_rows: u32,
    pub frozen_cols: u32,
    pub total_rows: u32,
    pub total_cols: u32,
    pub total_width_px: u32,
    pub total_height_px: u32,
    pub cells: Vec<CellSummary>,
    pub recalc: RecalcStatus,
    pub can_undo: bool,
    pub can_redo: bool,
    pub cells_truncated: bool,
    pub fingerprint: [u8; 32],
    /// Navigation epoch echoed from the [`GridViewport`] that produced this patch.
    pub nav_epoch: u32,
    /// Navigation sequence echoed from the [`GridViewport`] that produced this patch.
    pub nav_seq: u64,
    /// The viewport's selection, grown to take in every merged cell it touches.
    pub selection: GridRange,
    /// The sheet has merged cells, on screen or not.
    pub has_merges: bool,
    /// Some results on this sheet may be out of date, on screen or not.
    pub stale_here: bool,
}

/// An inclusive rectangle of cells.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GridRange {
    pub start_row: u32,
    pub start_col: u32,
    pub end_row: u32,
    pub end_col: u32,
}

impl GridRange {
    /// The smallest range holding both cells.
    pub fn spanning(a: (u32, u32), b: (u32, u32)) -> Self {
        Self {
            start_row: a.0.min(b.0),
            start_col: a.1.min(b.1),
            end_row: a.0.max(b.0),
            end_col: a.1.max(b.1),
        }
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.start_row <= other.end_row
            && self.end_row >= other.start_row
            && self.start_col <= other.end_col
            && self.end_col >= other.start_col
    }

    pub fn union(&self, other: &Self) -> Self {
        Self {
            start_row: self.start_row.min(other.start_row),
            start_col: self.start_col.min(other.start_col),
            end_row: self.end_row.max(other.end_row),
            end_col: self.end_col.max(other.end_col),
        }
    }

    /// Grow until no range in `merges` is only partly inside.
    pub fn expanded(mut self, merges: impl Iterator<Item = Self> + Clone) -> Self {
        loop {
            let grown = merges
                .clone()
                .filter(|m| self.intersects(m))
                .fold(self, |range, m| range.union(&m));
            if grown == self {
                return self;
            }
            self = grown;
        }
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.start_row);
        w.u32(self.start_col);
        w.u32(self.end_row);
        w.u32(self.end_col);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            start_row: r.u32()?,
            start_col: r.u32()?,
            end_row: r.u32()?,
            end_col: r.u32()?,
        })
    }
}

impl GridPatch {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.sheet.0);
        w.bool(self.rtl);
        w.bool(self.protected);
        self.active.write(w);
        w.u32(self.active_row_index);
        w.u32(self.active_col_index);
        w.str(&self.active_raw);
        w.str(&self.active_display);
        w.bool(self.active_is_formula);
        w.u8(self.active_state.wire());
        StaleReason::write(&self.active_stale, w);
        w.bool(self.active_merge.is_some());
        if let Some(span) = &self.active_merge {
            span.write(w);
        }
        w.u32(self.visible_row_start);
        w.u32(self.visible_row_end);
        w.u32(self.visible_col_start);
        w.u32(self.visible_col_end);
        w.u32(self.frozen_rows);
        w.u32(self.frozen_cols);
        w.u32(self.total_rows);
        w.u32(self.total_cols);
        w.u32(self.total_width_px);
        w.u32(self.total_height_px);
        w.u16(self.cells.len().min(MAX_GRID_PATCH_CELLS) as u16);
        for cell in self.cells.iter().take(MAX_GRID_PATCH_CELLS) {
            cell.write(w);
        }
        self.recalc.write(w);
        w.bool(self.can_undo);
        w.bool(self.can_redo);
        w.bool(self.cells_truncated);
        w.raw(&self.fingerprint);
        w.u32(self.nav_epoch);
        w.u64(self.nav_seq);
        self.selection.write(w);
        w.bool(self.has_merges);
        w.bool(self.stale_here);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let sheet = SheetId(r.u32()?);
        let rtl = r.bool()?;
        let protected = r.bool()?;
        let active = CellRef::read(r)?;
        let active_row_index = r.u32()?;
        let active_col_index = r.u32()?;
        let active_raw = r.string(MAX_FORMULA_INPUT_BYTES)?;
        let active_display = r.string(MAX_CELL_SUMMARY_TEXT_BYTES)?;
        let active_is_formula = r.bool()?;
        let active_state = CellValueState::from_wire(r.u8()?)?;
        let active_stale = StaleReason::read(r)?;
        let active_merge = if r.bool()? {
            Some(CellSpan::read(r)?)
        } else {
            None
        };
        let visible_row_start = r.u32()?;
        let visible_row_end = r.u32()?;
        let visible_col_start = r.u32()?;
        let visible_col_end = r.u32()?;
        let frozen_rows = r.u32()?;
        let frozen_cols = r.u32()?;
        let total_rows = r.u32()?;
        let total_cols = r.u32()?;
        let total_width_px = r.u32()?;
        let total_height_px = r.u32()?;
        let count = r.u16()? as usize;
        if count > MAX_GRID_PATCH_CELLS {
            return Err(WebErrorCode::Limit);
        }
        let mut cells = Vec::with_capacity(count);
        for _ in 0..count {
            cells.push(CellSummary::read(r)?);
        }
        Ok(Self {
            sheet,
            rtl,
            protected,
            active,
            active_row_index,
            active_col_index,
            active_raw,
            active_display,
            active_is_formula,
            active_state,
            active_stale,
            active_merge,
            visible_row_start,
            visible_row_end,
            visible_col_start,
            visible_col_end,
            frozen_rows,
            frozen_cols,
            total_rows,
            total_cols,
            total_width_px,
            total_height_px,
            cells,
            recalc: RecalcStatus::read(r)?,
            can_undo: r.bool()?,
            can_redo: r.bool()?,
            cells_truncated: r.bool()?,
            fingerprint: r.array()?,
            nav_epoch: r.u32()?,
            nav_seq: r.u64()?,
            selection: GridRange::read(r)?,
            has_merges: r.bool()?,
            stale_here: r.bool()?,
        })
    }
}

/// Result of hit-testing a viewport point in a sheet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GridHit {
    pub hit: Option<CellRef>,
    pub row_index: u32,
    pub col_index: u32,
    pub merge: Option<CellSpan>,
    pub raw: String,
    pub display: String,
    pub is_formula: bool,
    pub state: CellValueState,
    /// Why the cell is [`CellValueState::Stale`].
    pub stale: Option<StaleReason>,
    pub in_frozen_row: bool,
    pub in_frozen_col: bool,
}

impl GridHit {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.bool(self.hit.is_some());
        if let Some(cell) = &self.hit {
            cell.write(w);
        }
        w.u32(self.row_index);
        w.u32(self.col_index);
        w.bool(self.merge.is_some());
        if let Some(span) = &self.merge {
            span.write(w);
        }
        w.str(&self.raw);
        w.str(&self.display);
        w.bool(self.is_formula);
        w.u8(self.state.wire());
        StaleReason::write(&self.stale, w);
        w.bool(self.in_frozen_row);
        w.bool(self.in_frozen_col);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let hit = if r.bool()? {
            Some(CellRef::read(r)?)
        } else {
            None
        };
        let row_index = r.u32()?;
        let col_index = r.u32()?;
        let merge = if r.bool()? {
            Some(CellSpan::read(r)?)
        } else {
            None
        };
        Ok(Self {
            hit,
            row_index,
            col_index,
            merge,
            raw: r.string(MAX_FORMULA_INPUT_BYTES)?,
            display: r.string(MAX_CELL_SUMMARY_TEXT_BYTES)?,
            is_formula: r.bool()?,
            state: CellValueState::from_wire(r.u8()?)?,
            stale: StaleReason::read(r)?,
            in_frozen_row: r.bool()?,
            in_frozen_col: r.bool()?,
        })
    }
}

/// Detailed cell inspection reply for formula bar hydration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellDetail {
    pub at: CellRef,
    pub row_index: u32,
    pub col_index: u32,
    pub raw: String,
    pub display: String,
    pub is_formula: bool,
    pub state: CellValueState,
    /// Why the cell is [`CellValueState::Stale`].
    pub stale: Option<StaleReason>,
    pub protected: bool,
    pub merge: Option<CellSpan>,
}

impl CellDetail {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.at.write(w);
        w.u32(self.row_index);
        w.u32(self.col_index);
        w.str(&self.raw);
        w.str(&self.display);
        w.bool(self.is_formula);
        w.u8(self.state.wire());
        StaleReason::write(&self.stale, w);
        w.bool(self.protected);
        w.bool(self.merge.is_some());
        if let Some(span) = &self.merge {
            span.write(w);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let at = CellRef::read(r)?;
        let row_index = r.u32()?;
        let col_index = r.u32()?;
        let raw = r.string(MAX_FORMULA_INPUT_BYTES)?;
        let display = r.string(MAX_CELL_SUMMARY_TEXT_BYTES)?;
        let is_formula = r.bool()?;
        let state = CellValueState::from_wire(r.u8()?)?;
        let stale = StaleReason::read(r)?;
        let protected = r.bool()?;
        let merge = if r.bool()? {
            Some(CellSpan::read(r)?)
        } else {
            None
        };
        Ok(Self {
            at,
            row_index,
            col_index,
            raw,
            display,
            is_formula,
            state,
            stale,
            protected,
            merge,
        })
    }
}

/// Whole-sheet Excel data-edge reply for `Ctrl+Arrow` / `End+Arrow` / `Ctrl+Shift+Arrow`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridEdge {
    pub sheet: SheetId,
    pub row_index: u32,
    pub col_index: u32,
    pub extend: bool,
    pub nav_epoch: u32,
    pub nav_seq: u64,
}

impl GridEdge {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.sheet.0);
        w.u32(self.row_index);
        w.u32(self.col_index);
        w.bool(self.extend);
        w.u32(self.nav_epoch);
        w.u64(self.nav_seq);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            sheet: SheetId(r.u32()?),
            row_index: r.u32()?,
            col_index: r.u32()?,
            extend: r.bool()?,
            nav_epoch: r.u32()?,
            nav_seq: r.u64()?,
        })
    }
}

/// Spreadsheet replies carried in [`super::frame::Reply::Sheet`] (wire tag `14`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetReply {
    Workbook(WorkbookSummary),
    Grid(GridPatch),
    Hit(GridHit),
    Cell(CellDetail),
    Edge(GridEdge),
    Clipboard(String),
}

impl SheetReply {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Workbook(wb) => {
                w.u8(1);
                wb.write(w);
            }
            Self::Grid(grid) => {
                w.u8(2);
                grid.write(w);
            }
            Self::Hit(hit) => {
                w.u8(3);
                hit.write(w);
            }
            Self::Cell(cell) => {
                w.u8(4);
                cell.write(w);
            }
            Self::Clipboard(text) => {
                w.u8(6);
                w.str(text);
            }
            Self::Edge(edge) => {
                w.u8(5);
                edge.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Workbook(WorkbookSummary::read(r)?),
            2 => Self::Grid(GridPatch::read(r)?),
            3 => Self::Hit(GridHit::read(r)?),
            4 => Self::Cell(CellDetail::read(r)?),
            5 => Self::Edge(GridEdge::read(r)?),
            6 => Self::Clipboard(r.string(MAX_COMMAND_TEXT_BYTES)?),
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

#[cfg(test)]
mod paste_tests {
    use super::*;
    use crate::web::frame::{Command, Op};

    #[test]
    fn clipboard_fields_preserve_quotes_ragged_rows_and_trailing_blanks() {
        let fields = paste_cells("a\tb\r\n=1\t\"two\nlines\"\n\"x\ty\"\t\"a\"\"b\"\r\n\"x\ty\nb\t")
            .map(|cell| (cell.row, cell.col, cell.value()))
            .collect::<Vec<_>>();
        assert_eq!(
            fields,
            [
                (0, 0, "a"),
                (0, 1, "b"),
                (1, 0, "=1"),
                (1, 1, "two\nlines"),
                (2, 0, "x\ty"),
                (2, 1, "a\"b"),
                (3, 0, "\"x"),
                (3, 1, "y"),
                (4, 0, "b"),
                (4, 1, ""),
            ]
            .map(|(r, c, s)| (r, c, String::from(s)))
        );
        assert_eq!(
            paste_range(CellRef::new(1, 3, 5), "a\t\nb").unwrap(),
            GridRange::spanning((3, 5), (4, 6))
        );
    }

    #[test]
    fn range_bounds_apply_to_clipboard_reads_replies_moves_and_tables() {
        let source = SheetRange {
            sheet: SheetId(1),
            range: GridRange::spanning((0, 0), (99, 999)),
        };
        let at = CellRef::new(1, 10, 10);
        let mut large = source;
        large.range.end_col += 1;
        let mut inverted = source;
        inverted.range.start_row = 100;
        for (area, valid) in [
            (source, true),
            (large, false),
            (inverted, false),
            (
                SheetRange {
                    sheet: SheetId(0),
                    ..source
                },
                false,
            ),
        ] {
            let request = SheetRequest::Clipboard {
                source: area,
                cut: true,
            };
            let mut bytes = Writer::new();
            request.write(&mut bytes);
            let decoded = SheetRequest::read(&mut Reader::new(&bytes.0));
            assert_eq!(decoded.is_ok(), valid);
            if valid {
                assert_eq!(decoded.unwrap(), request);
            }
            let edit = GridEdit::CreateTable {
                source: area,
                header_row: false,
                before: [17; 32],
                date: CivilDate::new(2026, 6, 15).unwrap(),
            };
            assert_eq!(edit.is_within_limits(), valid);
            let mut bytes = Writer::new();
            edit.write(&mut bytes);
            assert_eq!(bytes.0[0], 9);
            let decoded = GridEdit::read(&mut Reader::new(&bytes.0));
            assert_eq!(decoded.is_ok(), valid);
            if valid {
                assert_eq!(decoded.unwrap(), edit);
            }
        }
        for (source, at, valid) in [
            (source, at, true),
            (large, at, false),
            (source, CellRef::new(1, u32::MAX, 0), false),
            (source, CellRef::new(1, 0, MAX_GRID_COLS - 1), false),
        ] {
            let edit = GridEdit::MoveRange {
                source,
                at,
                before: [42; 32],
                date: CivilDate::new(2026, 6, 15).unwrap(),
            };
            assert_eq!(edit.is_within_limits(), valid);
            let op = Op {
                id: [9; 16],
                command: Command::Grid(edit),
            };
            let decoded = Op::from_bytes(&op.to_bytes());
            assert_eq!(decoded.is_ok(), valid);
            if valid {
                assert_eq!(decoded.unwrap(), op);
            }
        }
        for size in [MAX_COMMAND_TEXT_BYTES, MAX_COMMAND_TEXT_BYTES + 1] {
            let mut bytes = Writer::new();
            SheetReply::Clipboard("x".repeat(size)).write(&mut bytes);
            assert_eq!(
                SheetReply::read(&mut Reader::new(&bytes.0)).is_ok(),
                size == MAX_COMMAND_TEXT_BYTES
            );
        }
    }

    #[test]
    fn paste_limits_apply_to_the_sender_and_journal_decoder() {
        let date = CivilDate::new(2024, 2, 29).unwrap();
        let at = CellRef::new(1, 0, 0);
        let check = |at, text: String, date, valid| {
            let edit = GridEdit::Paste { at, text, date };
            assert_eq!(edit.is_within_limits(), valid);
            let op = Op {
                id: [7; 16],
                command: Command::Grid(edit),
            };
            let bytes = op.to_bytes();
            if valid {
                assert_eq!(Op::from_bytes(&bytes), Ok(op));
                assert!(Op::from_bytes(&bytes[..bytes.len() - 1]).is_err());
            } else {
                assert!(Op::from_bytes(&bytes).is_err());
            }
        };
        check(at, "أ\t\"b\nc\"".into(), date, true);
        check(at, "\n".repeat(MAX_PASTED_CELLS), date, true);
        check(at, "\n".repeat(MAX_PASTED_CELLS + 1), date, false);
        check(at, "x".repeat(MAX_COMMAND_TEXT_BYTES), date, true);
        check(at, "x".repeat(MAX_COMMAND_TEXT_BYTES + 1), date, false);
        check(at, String::new(), date, false);
        check(at, "a\tb".into(), CivilDate { day: 30, ..date }, false);
        check(CellRef::new(0, 0, 0), "1\t2".into(), date, false);
        check(CellRef::new(1, u32::MAX, 0), "1\n2".into(), date, false);
        check(
            CellRef::new(1, MAX_GRID_ROWS - 1, 0),
            "1\n2".into(),
            date,
            false,
        );
        check(
            CellRef::new(1, 0, MAX_GRID_COLS - 1),
            "1\n2\t3".into(),
            date,
            false,
        );
        check(
            CellRef::new(1, MAX_GRID_ROWS - 1, MAX_GRID_COLS - 2),
            "1\t2".into(),
            date,
            true,
        );
    }
}
