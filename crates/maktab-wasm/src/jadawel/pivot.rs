//! PivotTables: which cells one can be made of, and what it is made of now.
//!
//! The engine takes and gives a layout as one line of text. Its fields count from 1 there
//! and from 0 on the wire.

use super::{map_jadawel_error, JadawelSession};
use jadawel_core::model::{format_cell_ref, MergedRange, Sheet, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::EditSession;
use maktab_protocol::web::sheet::{CellRef, ColId, RowId, SheetId};
use maktab_protocol::web::studio::{
    clipped, GridArea, PivotField, PivotFilter, PivotLayout, PivotView, StudioEdit, Summary,
    MAX_PIVOT_FIELDS, MAX_STUDIO_CHOICES, MAX_STUDIO_COLUMNS, MAX_STUDIO_NAME_BYTES,
    MAX_STUDIO_TEXT_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use std::collections::{BTreeSet, HashSet};

/// Rows looked at for the end of a table.
const MAX_ROWS_READ: u32 = 20_000;
/// Rows looked at for the values of a field.
const MAX_ROWS_LISTED: u32 = MAX_ROWS_READ / 4;
/// Longest layout of a file that the panel shows.
const MAX_LINE_BYTES: usize = 32 * 1024;

const fn word(by: Summary) -> &'static str {
    match by {
        Summary::Sum => "sum",
        Summary::Count => "count",
        Summary::Numbers => "numbers",
        Summary::Average => "average",
        Summary::Min => "min",
        Summary::Max => "max",
    }
}

fn numbers(fields: &[u8]) -> String {
    let words: Vec<String> = fields
        .iter()
        .map(|field| (u32::from(*field) + 1).to_string())
        .collect();
    words.join(",")
}

/// The line of text for `layout`. A kept value with a space the line cannot carry is refused.
fn line_of(layout: &PivotLayout) -> Result<String, WebErrorCode> {
    let rows = match layout.rows.as_slice() {
        [] => "-".to_owned(),
        rows => numbers(rows),
    };
    let mut words = vec![format!("rows={rows}")];
    if !layout.columns.is_empty() {
        words.push(format!("columns={}", numbers(&layout.columns)));
    }
    let values: Vec<String> = layout
        .values
        .iter()
        .map(|(field, by)| format!("{}:{}", u32::from(*field) + 1, word(*by)))
        .collect();
    words.push(format!("values={}", values.join(",")));
    for filter in &layout.filters {
        let is_odd =
            |text: &String| text == "*" || text.chars().any(|ch| ch != ' ' && ch.is_whitespace());
        if filter.keep.iter().any(is_odd) {
            return Err(WebErrorCode::Unsupported);
        }
        let kept: Vec<String> = filter
            .keep
            .iter()
            .map(|text| {
                text.replace('%', "%25")
                    .replace(' ', "%20")
                    .replace('|', "%7C")
            })
            .collect();
        let kept = if kept.is_empty() {
            "*".to_owned()
        } else {
            kept.join("|")
        };
        words.push(format!("filter={}:{kept}", u32::from(filter.field) + 1));
    }
    Ok(words.join(" "))
}

fn field_of(text: &str) -> Option<u8> {
    let number: u32 = text.parse().ok()?;
    u8::try_from(number.checked_sub(1)?).ok()
}

/// A kept value as it was before [`line_of`] wrote it. Every sign is looked at once, so what
/// comes out of one is never taken for the beginning of another.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let (sign, len) = match after.as_bytes() {
            [b'2', b'0', ..] => (' ', 2),
            [b'2', b'5', ..] => ('%', 2),
            [b'7', b'C' | b'c', ..] => ('|', 2),
            _ => ('%', 0),
        };
        out.push(sign);
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

/// The layout in a line of text of the engine. One that the panel cannot show is `None`.
fn layout_of(line: &str) -> Option<PivotLayout> {
    if line.len() > MAX_LINE_BYTES {
        return None;
    }
    let fields = |text: &str| text.split(',').map(field_of).collect::<Option<Vec<u8>>>();
    let mut layout = PivotLayout::default();
    for word in line.split_whitespace() {
        let (part, rest) = word.split_once('=')?;
        match part {
            "rows" if rest == "-" => {}
            "rows" => layout.rows = fields(rest)?,
            "columns" => layout.columns = fields(rest)?,
            "values" => {
                for value in rest.split(',') {
                    let (field, by) = value.split_once(':').unwrap_or((value, "sum"));
                    let by = Summary::ALL
                        .iter()
                        .find(|summary| self::word(**summary) == by)?;
                    layout.values.push((field_of(field)?, *by));
                }
            }
            "filter" => {
                let (field, kept) = rest.split_once(':')?;
                let keep = if kept == "*" {
                    Vec::new()
                } else {
                    kept.split('|').map(plain).collect()
                };
                layout.filters.push(PivotFilter {
                    field: field_of(field)?,
                    keep,
                });
            }
            _ => return None,
        }
    }
    let is_small = [
        layout.rows.len(),
        layout.columns.len(),
        layout.filters.len(),
        layout.values.len(),
    ]
    .iter()
    .all(|count| *count <= MAX_PIVOT_FIELDS)
        && layout.filters.iter().all(|filter| {
            filter.keep.len() <= MAX_STUDIO_CHOICES
                && (filter.keep.iter()).all(|text| text.len() <= MAX_STUDIO_NAME_BYTES)
        });
    is_small.then_some(layout)
}

fn text_at(sheet: &Sheet, row: u32, col: u32) -> String {
    sheet
        .get_cell(row, col)
        .map(|cell| cell.value.to_plain_string())
        .unwrap_or_default()
}

/// The filled cells around one cell, as far as they touch, and whether these are all of them.
fn table_around(sheet: &Sheet, row: u32, col: u32) -> (MergedRange, bool) {
    let is_filled = |row: u32, col: u32| {
        sheet
            .get_cell(row, col)
            .is_some_and(|cell| !cell.value.is_empty())
    };
    let mut found = MergedRange::clamped(row, col, row, col);
    loop {
        let old = found;
        // Both ends share one limit, so a very long list costs no more above than below.
        let is_long = |found: MergedRange| found.end_row - found.start_row >= MAX_ROWS_READ;
        let in_row = |row: u32| (old.start_col..=old.end_col).any(|col| is_filled(row, col));
        while found.start_row > 0 && !is_long(found) && in_row(found.start_row - 1) {
            found.start_row -= 1;
        }
        while found.end_row + 1 < MAX_EXCEL_ROWS && !is_long(found) && in_row(found.end_row + 1) {
            found.end_row += 1;
        }
        let rows = found.start_row..=found.end_row;
        let in_col = |col: u32| rows.clone().any(|row| is_filled(row, col));
        let is_wide = (found.end_col - found.start_col + 1) as usize >= MAX_STUDIO_COLUMNS;
        if !is_wide && found.start_col > 0 && in_col(found.start_col - 1) {
            found.start_col -= 1;
        } else if !is_wide && found.end_col + 1 < MAX_EXCEL_COLS && in_col(found.end_col + 1) {
            found.end_col += 1;
        }
        if found == old {
            let goes_on = found.start_row > 0 && in_row(found.start_row - 1)
                || found.end_row + 1 < MAX_EXCEL_ROWS && in_row(found.end_row + 1)
                || found.start_col > 0 && in_col(found.start_col - 1)
                || found.end_col + 1 < MAX_EXCEL_COLS && in_col(found.end_col + 1);
            return (found, !goes_on);
        }
    }
}

/// The values below a heading, each once, and whether these are all of them.
fn values_below(
    sheet: &Sheet,
    area: MergedRange,
    col: u32,
    left: &mut usize,
) -> (Vec<String>, bool) {
    let last = area
        .end_row
        .min(area.start_row.saturating_add(MAX_ROWS_LISTED));
    let mut whole = last == area.end_row;
    let mut seen = HashSet::new();
    for row in area.start_row + 1..=last {
        let text = text_at(sheet, row, col);
        if seen.contains(&text) {
            continue;
        }
        if seen.len() >= MAX_STUDIO_CHOICES {
            whole = false;
            break;
        }
        // A value that is cut would match nothing.
        match left.checked_sub(text.len() + 4) {
            Some(rest) if text.len() <= MAX_STUDIO_NAME_BYTES => {
                *left = rest;
                seen.insert(text);
            }
            _ => whole = false,
        }
    }
    let mut values: Vec<String> = seen.into_iter().collect();
    values.sort_unstable();
    (values, whole)
}

/// The headings of `area` and what is below them, as far as it can be listed.
fn fields_of(sheet: &Sheet, area: MergedRange) -> Vec<PivotField> {
    let mut left = MAX_STUDIO_TEXT_BYTES;
    let mut fields: Vec<PivotField> = (area.start_col..=area.end_col)
        .take(MAX_STUDIO_COLUMNS)
        .map(|col| {
            let name = clipped(&text_at(sheet, area.start_row, col), MAX_STUDIO_NAME_BYTES);
            left = left.saturating_sub(name.len() + 8);
            PivotField {
                name,
                ..PivotField::default()
            }
        })
        .collect();
    for (field, col) in fields.iter_mut().zip(area.start_col..) {
        (field.values, field.whole) = values_below(sheet, area, col, &mut left);
    }
    fields
}

fn is_ready(sheet: &Sheet, area: MergedRange) -> bool {
    let mut names = BTreeSet::new();
    area.start_row < area.end_row
        && ((area.end_col - area.start_col) as usize) < MAX_STUDIO_COLUMNS
        && (area.start_col..=area.end_col).all(|col| {
            let name = text_at(sheet, area.start_row, col).trim().to_lowercase();
            !name.is_empty() && names.insert(name)
        })
}

/// The first row of `area`, one column after everything on the sheet.
fn free_place(sheet: &Sheet, area: MergedRange) -> (u32, u32) {
    let last = (&sheet.cells)
        .into_iter()
        .map(|(&(_, col), _)| col)
        .fold(area.end_col, u32::max);
    (area.start_row, (last + 2).min(MAX_EXCEL_COLS - 1))
}

impl JadawelSession {
    fn sheet_at(&self, id: SheetId) -> Result<(usize, &Sheet), WebErrorCode> {
        let index = self.sheet_ids.index_of(id).ok_or(WebErrorCode::Conflict)?;
        let sheet = self.session()?.workbook().sheets.get(index);
        Ok((index, sheet.ok_or(WebErrorCode::Conflict)?))
    }

    /// What the panel shows for the selected cells.
    pub(super) fn pivot_view(&self, area: &GridArea) -> Result<PivotView, WebErrorCode> {
        let (index, sheet) = self.sheet_at(area.sheet)?;
        let session: &EditSession = self.session()?;
        let report = session.pivot_layout(index, area.start_row, area.start_col);
        let (source, range, is_whole, layout) = match report {
            Some((source, range, line)) => (source, range, true, layout_of(&line)),
            None => {
                let marked = MergedRange::clamped(
                    area.start_row,
                    area.start_col,
                    area.end_row,
                    area.end_col,
                );
                let is_one =
                    (marked.start_row, marked.start_col) == (marked.end_row, marked.end_col);
                let (range, is_whole) = if is_one {
                    table_around(sheet, marked.start_row, marked.start_col)
                } else {
                    (marked, true)
                };
                (index, range, is_whole, None)
            }
        };
        let shown = session
            .workbook()
            .sheets
            .get(source)
            .ok_or(WebErrorCode::Conflict)?;
        let (row, col) = free_place(shown, range);
        let sheet = self.sheet_ids.id_of(source).ok_or(WebErrorCode::Conflict)?;
        Ok(PivotView {
            source: GridArea {
                sheet,
                start_row: range.start_row,
                start_col: range.start_col,
                end_row: range.end_row,
                end_col: range.end_col,
            },
            fields: fields_of(shown, range),
            layout,
            // Of a longer table the headings or some rows would be missing, and nobody would see
            // that in the sums. It can still be selected by hand.
            ready: is_whole && is_ready(shown, range),
            at: CellRef {
                sheet,
                row: RowId(row),
                col: ColId(col),
            },
        })
    }

    /// Refuse to keep only some values of a field that has more than the panel lists: rows with
    /// the others would be left out, and nobody was asked about them. What the file keeps
    /// already may stay.
    fn check_kept(&self, edit: &StudioEdit) -> Result<(), WebErrorCode> {
        let (sheet, area, layout, old) = match edit {
            StudioEdit::PivotCreate { source, layout, .. } => {
                let area = MergedRange::clamped(
                    source.start_row,
                    source.start_col,
                    source.end_row,
                    source.end_col,
                );
                (self.sheet_at(source.sheet)?.1, area, layout, None)
            }
            StudioEdit::PivotChange { at, layout, .. } => {
                let (index, _) = self.sheet_at(at.sheet)?;
                let session: &EditSession = self.session()?;
                let (source, area, line) = session
                    .pivot_layout(index, at.row.0, at.col.0)
                    .ok_or(WebErrorCode::Conflict)?;
                let sheet = session.workbook().sheets.get(source);
                let sheet = sheet.ok_or(WebErrorCode::Conflict)?;
                (sheet, area, layout, layout_of(&line))
            }
            _ => return Ok(()),
        };
        for filter in &layout.filters {
            let is_old = old.as_ref().is_some_and(|old| old.filters.contains(filter));
            if filter.keep.is_empty() || is_old {
                continue;
            }
            let col = area.start_col.saturating_add(u32::from(filter.field));
            let mut left = MAX_STUDIO_TEXT_BYTES;
            if !values_below(sheet, area, col, &mut left).1 {
                return Err(WebErrorCode::Unsupported);
            }
        }
        Ok(())
    }

    /// Make, change or refresh a PivotTable. It is one step of the undo history, and a
    /// refused one leaves the workbook as it was.
    pub(super) fn apply_pivot(&mut self, edit: &StudioEdit) -> Result<(), WebErrorCode> {
        if !self.editable {
            return Err(WebErrorCode::Permission);
        }
        let (at, line, rtl, date) = match edit {
            StudioEdit::PivotCreate {
                at,
                layout,
                rtl,
                date,
                ..
            } => {
                let place = format_cell_ref(at.row.0, at.col.0);
                let line = format!("{} at={place}", line_of(layout)?);
                (*at, line, *rtl, *date)
            }
            StudioEdit::PivotChange {
                at,
                layout,
                rtl,
                date,
            } => (*at, format!("edit {}", line_of(layout)?), *rtl, *date),
            StudioEdit::PivotRefresh { at, rtl, date } => (*at, "refresh".to_owned(), *rtl, *date),
            _ => return Err(WebErrorCode::Unsupported),
        };
        let (index, row, col) = self.sheet_ids.resolve_cell(at)?;
        if self.sheet_at(at.sheet)?.1.protected {
            return Err(WebErrorCode::Permission);
        }
        let area = match edit {
            StudioEdit::PivotCreate { source, .. } => MergedRange::clamped(
                source.start_row,
                source.start_col,
                source.end_row,
                source.end_col,
            ),
            _ => MergedRange::clamped(row, col, row, col),
        };
        self.check_kept(edit)?;
        let date = super::to_core_date(date)?;
        let started = (self.telemetry_clock)();
        let session = self.session_mut()?;
        session.set_civil_date(Some(date));
        let made = session.create_pivot(index, area, &line, rtl);
        session.set_civil_date(None);
        made.map_err(|error| map_jadawel_error(&error))?;
        let report = session.recalc_report().clone();
        self.journaled_date = Some(date);
        self.cache_only = false;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.emit_recalc_event(&report, started);
        Ok(())
    }
}
