//! Workbooks (`.xlsx`) with the Jadawel engine.
use super::{
    decode, encode, invalid, locked, missing, not_kept, too_large, unit, unreadable, unsupported,
    Hits, Reply,
};
use jadawel_core::{
    edit::{number_format_is_valid, BorderPatch, EditSession, StylePatch as CellPatch},
    model::{
        BorderEdge, BorderLineStyle, CellError, CellStyle, Color, ColumnSpec, FillStyle,
        HorizontalAlign, MergedRange, RowSpec, VerticalAlign, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
    },
    parse_bytes, write_xlsx, Cell, CellValue, JadawelError, SecurityLimits, Sheet, Workbook,
};
use maktab_protocol::agents::{
    hex_color, parse_hex_color, shorten, AgentError, AgentErrorCode, Axis, ChangeEffect,
    CommentTarget, DocumentItem, EngineEdit, JadawelMutation, JadawelSeed, JadawelStylePatch,
    JadawelStyleTarget, PartRange, RevertStep, SeedCellValue, StylePatch, TargetPath, UnitChange,
    UnitDigest, MAX_AGENT_ITEMS, MAX_AGENT_TARGETS, OUTLINE_CHARS,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

/// Most cells of deleted rows or columns that are kept for undo.
const MAX_KEPT: usize = 20_000;
/// Excel's limit for the text of one cell.
const MAX_CELL_CHARS: usize = 32_767;
/// Functions that load something from outside the workbook when somebody opens it.
const OUTSIDE: [&str; 5] = ["WEBSERVICE(", "IMAGE(", "RTD(", "CALL(", "REGISTER.ID("];

const LINES: [(&str, BorderLineStyle); 14] = [
    ("none", BorderLineStyle::None),
    ("hair", BorderLineStyle::Hair),
    ("thin", BorderLineStyle::Thin),
    ("medium", BorderLineStyle::Medium),
    ("thick", BorderLineStyle::Thick),
    ("dashed", BorderLineStyle::Dashed),
    ("dotted", BorderLineStyle::Dotted),
    ("double", BorderLineStyle::Double),
    ("medium_dashed", BorderLineStyle::MediumDashed),
    ("dash_dot", BorderLineStyle::DashDot),
    ("dash_dot_dot", BorderLineStyle::DashDotDot),
    ("medium_dash_dot", BorderLineStyle::MediumDashDot),
    ("medium_dash_dot_dot", BorderLineStyle::MediumDashDotDot),
    ("slant_dash_dot", BorderLineStyle::SlantDashDot),
];
const ACROSS: [(&str, HorizontalAlign); 8] = [
    ("general", HorizontalAlign::General),
    ("left", HorizontalAlign::Left),
    ("center", HorizontalAlign::Center),
    ("right", HorizontalAlign::Right),
    ("justify", HorizontalAlign::Justify),
    ("distributed", HorizontalAlign::Distributed),
    ("center_across", HorizontalAlign::CenterContinuous),
    ("fill", HorizontalAlign::Fill),
];
const DOWN: [(&str, VerticalAlign); 5] = [
    ("top", VerticalAlign::Top),
    ("center", VerticalAlign::Center),
    ("bottom", VerticalAlign::Bottom),
    ("justify", VerticalAlign::Justify),
    ("distributed", VerticalAlign::Distributed),
];

fn named<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

fn name_of<T: Copy + PartialEq>(table: &[(&'static str, T)], value: T) -> &'static str {
    table
        .iter()
        .find(|(_, v)| *v == value)
        .map_or(table[0].0, |(n, _)| n)
}

/// What undo needs to put a place back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Before {
    Cell(OldCell),
    Size(OldSize),
    Name(String),
    Lines(Lines),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OldValue {
    Empty,
    Text(String),
    /// As text, because that keeps every digit.
    Number(String),
    Bool(bool),
    Error(String),
    Formula {
        text: String,
        spills: bool,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct OldCell {
    value: OldValue,
    look: Look,
    /// There was no cell, only the look of its row or column.
    absent: bool,
}

/// The formatting that agents can change.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Look {
    /// Bold, italic, underlined, struck through, wrapped, and text after an apostrophe.
    flags: [bool; 6],
    family: String,
    size: f32,
    ink: Option<[u8; 4]>,
    theme_ink: bool,
    fill: Option<[u8; 4]>,
    /// Left, right, top and bottom.
    lines: [(String, Option<[u8; 4]>); 4],
    across: String,
    down: String,
    order: u8,
    format_id: u32,
    format: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct OldSize {
    px: Option<f32>,
    hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    look: Option<Look>,
}

/// Deleted rows or columns. Positions along the deleted axis start at the first of them.
#[derive(Default, Serialize, Deserialize)]
struct Lines {
    cells: Vec<(u32, u32, OldCell)>,
    sizes: Vec<(u32, OldSize)>,
    /// Start and end along the deleted axis, then along the other one.
    merges: Vec<(i64, i64, u32, u32)>,
    repairs: Vec<Repair>,
}

/// A cell elsewhere, such as a total, that the deletion changed for good.
#[derive(Serialize, Deserialize)]
struct Repair {
    sheet: u32,
    row: u32,
    col: u32,
    /// What it holds after the rows are back. Something else means that somebody changed it.
    seen: String,
    before: OldCell,
}

fn rgba(color: Color) -> [u8; 4] {
    [color.r, color.g, color.b, color.a]
}

fn color(rgba: [u8; 4]) -> Color {
    Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3])
}

impl Look {
    fn of(wb: &Workbook, style_id: usize) -> Self {
        let style = wb.style(style_id);
        let line = |edge: BorderEdge| {
            let name = name_of(&LINES, edge.style).to_owned();
            (name, edge.color.map(rgba))
        };
        let own_format = wb.number_formats.get(&style.num_fmt_id);
        Self {
            flags: [
                style.font.bold,
                style.font.italic,
                style.font.underline,
                style.font.strikethrough,
                style.alignment.wrap_text,
                style.quote_prefix,
            ],
            family: style.font.family.to_string(),
            size: style.font.size_pt,
            ink: style.font.color.map(rgba),
            theme_ink: style.font.theme_text,
            fill: style.fill.background.map(rgba),
            lines: [
                line(style.borders.left),
                line(style.borders.right),
                line(style.borders.top),
                line(style.borders.bottom),
            ],
            across: name_of(&ACROSS, style.alignment.horizontal).to_owned(),
            down: name_of(&DOWN, style.alignment.vertical).to_owned(),
            order: style.alignment.reading_order,
            format_id: style.num_fmt_id,
            format: style
                .num_fmt_code
                .as_ref()
                .or(own_format)
                .map(ToString::to_string),
        }
    }

    /// Set only what differs, so the rest keeps its link to the theme.
    fn apply_to(&self, style: &mut CellStyle) {
        [
            style.font.bold,
            style.font.italic,
            style.font.underline,
            style.font.strikethrough,
            style.alignment.wrap_text,
            style.quote_prefix,
        ] = self.flags;
        if *style.font.family != *self.family {
            style.font.family = self.family.as_str().into();
        }
        style.font.size_pt = self.size;
        if style.font.color.map(rgba) != self.ink || style.font.theme_text != self.theme_ink {
            style.theme_ink = None;
            style.font.color = self.ink.map(color);
            style.font.theme_text = self.theme_ink;
        }
        if style.fill.background.map(rgba) != self.fill {
            style.theme_fill = None;
            style.fill = FillStyle {
                background: self.fill.map(color),
                ..FillStyle::default()
            };
        }
        let sides = [
            &mut style.borders.left,
            &mut style.borders.right,
            &mut style.borders.top,
            &mut style.borders.bottom,
        ];
        for (side, (name, ink)) in sides.into_iter().zip(&self.lines) {
            *side = BorderEdge {
                style: named(&LINES, name).unwrap_or_default(),
                color: ink.map(color),
            };
        }
        style.alignment.horizontal = named(&ACROSS, &self.across).unwrap_or_default();
        style.alignment.vertical = named(&DOWN, &self.down).unwrap_or_default();
        style.alignment.reading_order = self.order;
        if style.num_fmt_id != self.format_id
            || style.num_fmt_code.as_deref() != self.format.as_deref()
        {
            style.num_fmt_id = self.format_id;
            style.num_fmt_code = self.format.as_deref().map(Into::into);
        }
    }
}

/// The visible part of a look, the same in two files that show the same.
fn seen(wb: &Workbook, style_id: usize) -> String {
    let look = Look::of(wb, style_id);
    let black = [0, 0, 0, 255];
    let lines = look.lines.iter().map(|(style, ink)| {
        if style == "none" {
            String::new()
        } else {
            format!("{style}{:?}", ink.unwrap_or(black))
        }
    });
    format!(
        "{:?}|{}|{:?}|{:?}|{}|{}|{}|{}|{}",
        &look.flags[..5],
        look.size,
        look.ink.unwrap_or(black),
        look.fill,
        lines.collect::<Vec<_>>().join(","),
        look.across,
        look.down,
        look.order,
        wb.format_code_for(style_id).unwrap_or("General"),
    )
}

fn failed(error: JadawelError) -> AgentError {
    match error {
        JadawelError::SecurityLimit(_) => too_large(),
        JadawelError::FormulaParse(_) => invalid("the formula can't be read"),
        _ => unsupported("the workbook can't take this change"),
    }
}

fn open(bytes: &[u8]) -> Reply<Workbook> {
    let limits = SecurityLimits::default();
    parse_bytes(bytes, Some("workbook.xlsx"), &limits).map_err(|error| match error {
        JadawelError::SecurityLimit(_) => too_large(),
        _ => unreadable(),
    })
}

fn open_to_edit(bytes: &[u8]) -> Reply<Workbook> {
    let wb = open(bytes)?;
    if !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|sheet| sheet.truncated) {
        return Err(too_large());
    }
    Ok(wb)
}

fn with_session<T>(
    wb: &mut Workbook,
    act: impl FnOnce(&mut EditSession) -> jadawel_core::Result<T>,
) -> Reply<T> {
    let mut session = EditSession::from_workbook(wb.clone());
    let done = act(&mut session).map_err(failed)?;
    *wb = session.workbook().clone();
    Ok(done)
}

/// Work the formulas out, write, read back and compare. The cells in `touched` must also look
/// the same.
fn save(wb: Workbook, touched: &[UnitChange]) -> Reply<Vec<u8>> {
    let mut session = EditSession::from_workbook(wb);
    match session.recalculate_in_place_with_date(None) {
        // Without a clock, today's date stays as it was.
        Ok(_) | Err(JadawelError::InvalidClock(_)) => {}
        Err(error) => return Err(failed(error)),
    }
    let wb = session.workbook();
    let bytes = write_xlsx(wb).map_err(failed)?;
    let back = open(&bytes)?;
    let same_sheets = wb.sheets.len() == back.sheets.len()
        && wb
            .sheets
            .iter()
            .zip(&back.sheets)
            .all(|(a, b)| a.name == b.name && a.right_to_left == b.right_to_left);
    let same_looks = || {
        touched.iter().all(|change| {
            let Some((s, row, col)) = cell_of(&change.target) else {
                return true;
            };
            let look = |wb: &Workbook| {
                let sheet = wb.sheets.get(s)?;
                Some(seen(wb, style_at(sheet, row, col)))
            };
            look(wb) == look(&back)
        })
    };
    if same_sheets && differences(wb, &back, false).is_empty() && same_looks() {
        Ok(bytes)
    } else {
        Err(not_kept())
    }
}

fn sheet_path(sheet: usize) -> TargetPath {
    TargetPath::new(Axis::Sheet, sheet as u32)
}

fn cell_path(sheet: usize, row: u32, col: u32) -> TargetPath {
    sheet_path(sheet).at(Axis::Row, row).at(Axis::Col, col)
}

const fn line_axis(rows: bool) -> Axis {
    if rows {
        Axis::Row
    } else {
        Axis::Col
    }
}

fn size_path(sheet: usize, rows: bool, at: u32) -> TargetPath {
    sheet_path(sheet).at(line_axis(rows), at).at(Axis::Size, 0)
}

/// The sheet, row and column of a cell's path.
fn cell_of(path: &TargetPath) -> Option<(usize, u32, u32)> {
    match path.steps() {
        [(Axis::Sheet, sheet), (Axis::Row, row), (Axis::Col, col)] => {
            Some((*sheet as usize, *row, *col))
        }
        _ => None,
    }
}

fn sheet_at(wb: &Workbook, name: &str) -> Reply<usize> {
    wb.sheet_index_by_name(name)
        .ok_or_else(|| missing("there is no such sheet"))
}

fn sheet_to_edit(wb: &Workbook, name: &str) -> Reply<usize> {
    let sheet = sheet_at(wb, name)?;
    if wb.sheets[sheet].protected {
        Err(locked("the sheet is protected"))
    } else {
        Ok(sheet)
    }
}

fn in_grid(row: u32, col: u32) -> Reply<()> {
    if row < MAX_EXCEL_ROWS && col < MAX_EXCEL_COLS {
        Ok(())
    } else {
        Err(invalid("the cell is outside the sheet"))
    }
}

fn style_at(sheet: &Sheet, row: u32, col: u32) -> usize {
    sheet
        .get_cell(row, col)
        .map(|cell| cell.style_id)
        .or_else(|| sheet.empty_style(row, col))
        .unwrap_or(0)
}

fn intern(wb: &mut Workbook, style: CellStyle) -> usize {
    match wb.styles.iter().position(|old| *old == style) {
        Some(id) => id,
        None => wb.add_style(style),
    }
}

/// The formulas that fill several cells: row, column and the cells they fill.
fn arrays(sheet: &Sheet) -> Vec<(u32, u32, MergedRange)> {
    let cells = sheet.cells.iter();
    cells
        .filter_map(|(&(row, col), cell)| cell.array_range.map(|range| (row, col, range)))
        .collect()
}

/// Whether a cell holds the result of a formula in another cell.
fn is_result(arrays: &[(u32, u32, MergedRange)], row: u32, col: u32) -> bool {
    arrays
        .iter()
        .any(|(r, c, range)| (*r, *c) != (row, col) && range.contains(row, col))
}

/// What somebody typed in a cell. The result of a formula doesn't count.
fn content(cell: Option<&Cell>) -> (Option<&str>, Option<&CellValue>) {
    match cell {
        Some(cell) if cell.formula.is_some() => (cell.formula.as_deref(), None),
        Some(cell) => (None, Some(&cell.value).filter(|value| !value.is_empty())),
        None => (None, None),
    }
}

fn content_text(cell: Option<&Cell>) -> String {
    match content(cell) {
        (Some(formula), _) => format!("={formula}"),
        (None, Some(CellValue::Number(n))) => format!("n{n}"),
        (None, Some(CellValue::Bool(b))) => format!("b{b}"),
        (None, Some(CellValue::Error(e))) => format!("e{e}"),
        (None, Some(value)) => format!("t{}", value.to_plain_string()),
        (None, None) => String::new(),
    }
}

/// The cells that differ between two states of a workbook.
fn differences(old: &Workbook, new: &Workbook, looks: bool) -> Vec<(usize, u32, u32)> {
    let mut found = Vec::new();
    let mut same_looks: HashMap<(usize, usize), bool> = HashMap::new();
    for (s, (was, is)) in old.sheets.iter().zip(&new.sheets).enumerate() {
        let (old_arrays, new_arrays) = (arrays(was), arrays(is));
        let places: BTreeSet<(u32, u32)> =
            was.cells.keys().chain(is.cells.keys()).copied().collect();
        for (row, col) in places {
            if is_result(&old_arrays, row, col) || is_result(&new_arrays, row, col) {
                continue;
            }
            let ids = (style_at(was, row, col), style_at(is, row, col));
            let same = content(was.get_cell(row, col)) == content(is.get_cell(row, col))
                && (!looks
                    || *same_looks
                        .entry(ids)
                        .or_insert_with(|| Look::of(old, ids.0) == Look::of(new, ids.1)));
            if !same {
                found.push((s, row, col));
            }
        }
    }
    found
}

/// What a cell held, or `None` when a restored one would lose something.
fn old_cell(wb: &Workbook, sheet: usize, row: u32, col: u32) -> Option<OldCell> {
    let page = &wb.sheets[sheet];
    let cell = page.get_cell(row, col);
    let value = match (cell, content(cell)) {
        (Some(cell), _) if cell.picture.is_some() || cell.fixed_array().is_some() => return None,
        (Some(cell), (Some(formula), _)) => OldValue::Formula {
            text: formula.to_owned(),
            spills: cell.spill.is_some(),
        },
        (_, (_, None)) => OldValue::Empty,
        (_, (_, Some(value))) => match value {
            CellValue::Empty => OldValue::Empty,
            CellValue::Number(n) => OldValue::Number(n.to_string()),
            CellValue::Text(text) => OldValue::Text(text.to_string()),
            CellValue::Bool(b) => OldValue::Bool(*b),
            CellValue::Error(e) => OldValue::Error(e.to_string()),
            CellValue::RichText(_) => return None,
        },
    };
    Some(OldCell {
        value,
        look: Look::of(wb, style_at(page, row, col)),
        absent: cell.is_none(),
    })
}

fn lost() -> AgentError {
    AgentErrorCode::NotReversible.into()
}

fn restore_cell(
    wb: &mut Workbook,
    sheet: usize,
    (row, col): (u32, u32),
    before: &OldCell,
) -> Reply<()> {
    let page = wb.sheets.get(sheet).ok_or_else(lost)?;
    if before.absent {
        wb.sheets[sheet].cells.remove(&(row, col));
        return Ok(());
    }
    let hyperlink = page.get_cell(row, col).and_then(|c| c.hyperlink.clone());
    let mut style = wb.style(style_at(page, row, col)).clone();
    before.look.apply_to(&mut style);
    let mut cell = Cell {
        style_id: intern(wb, style),
        hyperlink,
        ..Cell::default()
    };
    match &before.value {
        OldValue::Empty => {}
        OldValue::Text(text) => cell.value = CellValue::text(text.as_str()),
        OldValue::Number(n) => cell.value = CellValue::Number(n.parse().map_err(|_| lost())?),
        OldValue::Bool(b) => cell.value = CellValue::Bool(*b),
        OldValue::Error(code) => {
            cell.value = CellValue::Error(CellError::from_code(code).ok_or_else(lost)?);
        }
        OldValue::Formula { text, spills } => {
            cell.formula = Some(text.as_str().into());
            cell.spill = spills.then(Arc::default);
        }
    }
    wb.sheets[sheet].set_cell(row, col, cell);
    Ok(())
}

fn cell_changes(old: &Workbook, new: &Workbook) -> Reply<Vec<UnitChange>> {
    let places = differences(old, new, true);
    if places.len() > MAX_AGENT_TARGETS * 2 {
        return Err(too_large());
    }
    places
        .into_iter()
        .map(|(s, row, col)| {
            let change = UnitChange::new(cell_path(s, row, col), ChangeEffect::Changed);
            Ok(match old_cell(old, s, row, col) {
                Some(before) => change.with_before(encode(&Before::Cell(before))?),
                None => change,
            })
        })
        .collect()
}

/// The size somebody gave a row or column. Sizes that follow the content don't count.
fn own_size(sheet: &Sheet, rows: bool, at: u32) -> (Option<f32>, bool) {
    if rows {
        sheet.rows.get(&at).map_or((None, false), |spec| {
            (spec.height_px.filter(|_| !spec.fitted), spec.hidden)
        })
    } else {
        sheet.columns.get(&at).map_or((None, false), |spec| {
            (spec.width_px.filter(|_| !spec.fitted), spec.hidden)
        })
    }
}

fn old_size(wb: &Workbook, sheet: usize, rows: bool, at: u32) -> OldSize {
    let page = &wb.sheets[sheet];
    let (px, hidden) = own_size(page, rows, at);
    let style = if rows {
        page.rows.get(&at).and_then(|spec| spec.default_style_id)
    } else {
        page.columns.get(&at).and_then(|spec| spec.default_style_id)
    };
    OldSize {
        px,
        hidden,
        look: style.map(|id| Look::of(wb, id)),
    }
}

fn restore_size(wb: &mut Workbook, sheet: usize, rows: bool, at: u32, before: &OldSize) {
    let style = before.look.as_ref().map(|look| {
        let mut style = wb.style(0).clone();
        look.apply_to(&mut style);
        intern(wb, style)
    });
    let Some(page) = wb.sheets.get_mut(sheet) else {
        return;
    };
    if rows {
        let spec = page.rows.entry(at).or_default();
        spec.height_px = before.px;
        spec.hidden = before.hidden;
        spec.fitted = false;
        spec.default_style_id = style.or(spec.default_style_id);
        if *spec == RowSpec::default() {
            page.rows.remove(&at);
        }
    } else {
        let spec = page.columns.entry(at).or_default();
        spec.excel_width = None;
        spec.width_px = before.px;
        spec.hidden = before.hidden;
        spec.fitted = false;
        spec.default_style_id = style.or(spec.default_style_id);
        if *spec == ColumnSpec::default() {
            page.columns.remove(&at);
        }
    }
}

/// Write typed values. Formulas go through the editor, which checks them.
fn write_cells(wb: &mut Workbook, sheet: usize, edits: &[(u32, u32, &SeedCellValue)]) -> Reply<()> {
    let filled = arrays(&wb.sheets[sheet]);
    let mut session: Option<EditSession> = None;
    for &(row, col, value) in edits {
        in_grid(row, col)?;
        let page = &wb.sheets[sheet];
        let old = page.get_cell(row, col);
        if is_result(&filled, row, col) || old.is_some_and(|c| c.fixed_array().is_some()) {
            return Err(invalid("the cell belongs to a formula that fills several"));
        }
        let heading =
            |t: &jadawel_core::table::Table| t.is_header_row(row) && t.range.contains(row, col);
        if page.tables.iter().any(heading) {
            return Err(unsupported("table headings can only be changed in the app"));
        }
        let mut cell = Cell {
            style_id: style_at(page, row, col),
            hyperlink: old.and_then(|c| c.hyperlink.clone()),
            ..Cell::default()
        };
        match value {
            SeedCellValue::Empty => {}
            SeedCellValue::Number(n) if n.is_finite() => cell.value = CellValue::Number(*n),
            SeedCellValue::Number(_) => return Err(invalid("the number isn't finite")),
            SeedCellValue::Bool(b) => cell.value = CellValue::Bool(*b),
            SeedCellValue::Text(text) => {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                if text.encode_utf16().count() > MAX_CELL_CHARS {
                    return Err(too_large());
                }
                // Text that looks like a formula must never become one.
                if text.starts_with('=') && !wb.style(cell.style_id).quote_prefix {
                    let mut style = wb.style(cell.style_id).clone();
                    style.quote_prefix = true;
                    cell.style_id = intern(wb, style);
                }
                cell.value = CellValue::text(text);
            }
            SeedCellValue::Formula(formula) => {
                let raw = format!("={}", formula.trim().trim_start_matches('=').trim());
                let upper = raw.to_uppercase();
                if OUTSIDE.iter().any(|name| upper.contains(name)) {
                    return Err(unsupported(
                        "this formula would load something from outside",
                    ));
                }
                if !wb.reads_as_formula(&raw) {
                    return Err(invalid("the formula can't be read"));
                }
                let session = session.get_or_insert_with(|| EditSession::from_workbook(wb.clone()));
                session
                    .set_cell_input(sheet, row, col, &raw)
                    .map_err(failed)?;
                let book = session.workbook();
                let made = book.sheets[sheet].get_cell(row, col);
                let Some(made) = made.filter(|cell| cell.formula.is_some()) else {
                    return Err(invalid("the cell is formatted as text"));
                };
                cell.formula.clone_from(&made.formula);
                cell.spill = made.spill.as_ref().map(|_| Arc::default());
                cell.style_id = intern(wb, book.style(made.style_id).clone());
            }
        }
        let empty = cell.value.is_empty() && cell.formula.is_none();
        if empty && cell.hyperlink.is_none() && cell.style_id == 0 {
            wb.sheets[sheet].cells.remove(&(row, col));
        } else {
            wb.sheets[sheet].set_cell(row, col, cell);
        }
    }
    Ok(())
}

fn check_lines(wb: &Workbook, sheet: usize, rows: bool, at: u32, count: u32) -> Reply<()> {
    let end = at.saturating_add(count);
    let limit = if rows { MAX_EXCEL_ROWS } else { MAX_EXCEL_COLS };
    if count == 0 || end > limit {
        return Err(invalid("the rows or columns are outside the sheet"));
    }
    if !wb.sheets[sheet].filter_hidden_rows.is_empty() {
        return Err(unsupported("a filter hides rows of this sheet"));
    }
    Ok(())
}

fn insert_lines(
    wb: &mut Workbook,
    sheet: usize,
    rows: bool,
    at: u32,
    count: u32,
) -> Reply<Vec<UnitChange>> {
    check_lines(wb, sheet, rows, at, count)?;
    with_session(wb, |s| {
        if rows {
            s.insert_rows(sheet, at, count)
        } else {
            s.insert_cols(sheet, at, count)
        }
    })?;
    let target = sheet_path(sheet).at(line_axis(rows), at);
    Ok(vec![
        UnitChange::new(target, ChangeEffect::Created).moving(count)
    ])
}

fn remove_lines(wb: &mut Workbook, sheet: usize, rows: bool, at: u32, count: u32) -> Reply<()> {
    check_lines(wb, sheet, rows, at, count)?;
    with_session(wb, |s| {
        if rows {
            s.delete_rows(sheet, at, count)
        } else {
            s.delete_cols(sheet, at, count)
        }
    })
    .map(|_| ())
}

fn delete_lines(
    wb: &mut Workbook,
    sheet: usize,
    rows: bool,
    at: u32,
    count: u32,
) -> Reply<Vec<UnitChange>> {
    let old = wb.clone();
    remove_lines(wb, sheet, rows, at, count)?;
    let target = sheet_path(sheet).at(line_axis(rows), at);
    let change = UnitChange::new(target, ChangeEffect::Removed).moving(count);
    Ok(vec![
        match lines_before(&old, wb, sheet, rows, (at, count)) {
            Some(before) => change.with_before(encode(&Before::Lines(before))?),
            None => change,
        },
    ])
}

/// Everything undo needs to bring deleted rows or columns back, tried once on a copy.
fn lines_before(
    old: &Workbook,
    new: &Workbook,
    sheet: usize,
    rows: bool,
    (at, count): (u32, u32),
) -> Option<Lines> {
    let page = &old.sheets[sheet];
    let end = at + count;
    let mut lines = Lines::default();
    for &(row, col) in page.cells.keys() {
        let (along, across) = if rows { (row, col) } else { (col, row) };
        if (at..end).contains(&along) {
            if lines.cells.len() >= MAX_KEPT {
                return None;
            }
            let before = old_cell(old, sheet, row, col)?;
            lines.cells.push((along - at, across, before));
        }
    }
    let sized: Vec<u32> = if rows {
        page.rows.range(at..end).map(|(row, _)| *row).collect()
    } else {
        page.columns.range(at..end).map(|(col, _)| *col).collect()
    };
    for line in sized {
        let size = old_size(old, sheet, rows, line);
        lines.sizes.push((line - at, size));
    }
    for merge in &page.merged_cells {
        let (from, to, side, side_end) = if rows {
            (
                merge.start_row,
                merge.end_row,
                merge.start_col,
                merge.end_col,
            )
        } else {
            (
                merge.start_col,
                merge.end_col,
                merge.start_row,
                merge.end_row,
            )
        };
        if from < end && to >= at {
            let place = |line: u32| i64::from(line) - i64::from(at);
            lines.merges.push((place(from), place(to), side, side_end));
        }
    }
    let mut trial = new.clone();
    restore_lines(&mut trial, sheet, rows, (at, count), &lines).ok()?;
    for (s, row, col) in differences(old, &trial, true) {
        if lines.repairs.len() >= 1_000 {
            return None;
        }
        lines.repairs.push(Repair {
            sheet: s as u32,
            row,
            col,
            seen: content_text(trial.sheets[s].get_cell(row, col)),
            before: old_cell(old, s, row, col)?,
        });
    }
    Some(lines)
}

fn restore_lines(
    wb: &mut Workbook,
    sheet: usize,
    rows: bool,
    (at, count): (u32, u32),
    lines: &Lines,
) -> Reply<()> {
    insert_lines(wb, sheet, rows, at, count)?;
    let page = &mut wb.sheets[sheet];
    let new = at..at + count;
    page.cells
        .retain(|&(row, col), _| !new.contains(if rows { &row } else { &col }));
    for line in new {
        if rows {
            page.rows.remove(&line);
        } else {
            page.columns.remove(&line);
        }
    }
    for (offset, size) in &lines.sizes {
        restore_size(wb, sheet, rows, at + offset, size);
    }
    for (offset, across, before) in &lines.cells {
        let place = if rows {
            (at + offset, *across)
        } else {
            (*across, at + offset)
        };
        restore_cell(wb, sheet, place, before)?;
    }
    let page = &mut wb.sheets[sheet];
    for (from, to, side, side_end) in &lines.merges {
        let place = |offset: &i64| u32::try_from(i64::from(at) + offset).map_err(|_| lost());
        let (from, to) = (place(from)?, place(to)?);
        let merge = if rows {
            MergedRange::clamped(from, *side, to, *side_end)
        } else {
            MergedRange::clamped(*side, from, *side_end, to)
        };
        page.merged_cells.retain(|m| {
            m.end_row < merge.start_row
                || m.start_row > merge.end_row
                || m.end_col < merge.start_col
                || m.start_col > merge.end_col
        });
        page.merged_cells.push(merge);
    }
    for repair in &lines.repairs {
        let s = repair.sheet as usize;
        let place = (repair.row, repair.col);
        let now = wb.sheets.get(s).map(|p| p.get_cell(place.0, place.1));
        if now.is_some_and(|cell| content_text(cell) == repair.seen) {
            restore_cell(wb, s, place, &repair.before)?;
        }
    }
    Ok(())
}

pub(super) fn create(seed: &JadawelSeed) -> Reply<Vec<u8>> {
    let cells: usize = seed.sheets.iter().map(|sheet| sheet.cells.len()).sum();
    if seed.sheets.len() > 50 || cells > 100_000 {
        return Err(too_large());
    }
    let rtl = seed.sheets.first().is_some_and(|sheet| sheet.rtl);
    let mut wb = EditSession::new_blank(rtl).workbook().clone();
    with_session(&mut wb, |s| {
        for (at, sheet) in seed.sheets.iter().enumerate() {
            if at == 0 {
                s.rename_sheet(0, &sheet.name)?;
            } else {
                s.add_sheet(&sheet.name, sheet.rtl)?;
            }
        }
        Ok(())
    })?;
    for (at, sheet) in seed.sheets.iter().enumerate() {
        let cells: Vec<(u32, u32, &SeedCellValue)> = sheet
            .cells
            .iter()
            .map(|(row, col, value)| (*row, *col, value))
            .collect();
        write_cells(&mut wb, at, &cells)?;
        for style in &sheet.styles {
            let JadawelStyleTarget::CellRange { sheet: name, .. } = &style.target;
            if wb.sheet_index_by_name(name) != Some(at) {
                return Err(invalid("a style names another sheet"));
            }
            apply_style(&mut wb, at, style)?;
        }
    }
    save(wb, &[])
}

fn cell_item(wb: &Workbook, sheet: usize, row: u32, col: u32, cell: &Cell) -> DocumentItem {
    let text = wb.format_cell_value(&cell.value, cell.style_id);
    let mut item = DocumentItem::new(cell_path(sheet, row, col), "cell", text);
    if !wb.sheets[sheet].hides_formula(wb, cell) {
        item.formula = cell.formula.as_ref().map(|formula| format!("={formula}"));
    }
    item
}

fn has_content(cell: &Cell) -> bool {
    !cell.value.is_empty() || cell.formula.is_some()
}

pub(super) fn outline(bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
    let wb = open(bytes)?;
    let mut items = Vec::new();
    for (at, sheet) in wb.sheets.iter().enumerate() {
        let mut item = DocumentItem::new(sheet_path(at), "sheet", sheet.name.as_str());
        let filled = || {
            let cells = sheet.cells.iter();
            cells.filter(|(_, cell)| has_content(cell))
        };
        let rows = filled().map(|((row, _), _)| row + 1).max().unwrap_or(0);
        let cols = filled().map(|((_, col), _)| col + 1).max().unwrap_or(0);
        item.size = Some((rows as f32, cols as f32));
        items.push(item);
        // The first row usually names the columns.
        let first = filled().next().map(|((row, _), _)| *row);
        for (&(row, col), cell) in filled()
            .take_while(|((row, _), _)| Some(*row) == first)
            .take(50)
        {
            let mut item = cell_item(&wb, at, row, col, cell);
            item.text = shorten(&item.text, OUTLINE_CHARS);
            items.push(item);
        }
    }
    Ok(items)
}

pub(super) fn read(bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
    let PartRange::Cells {
        sheet,
        start_row,
        start_col,
        end_row,
        end_col,
    } = part
    else {
        return Err(invalid("read a range of cells from this workbook"));
    };
    let wb = open(bytes)?;
    let at = sheet_at(&wb, sheet)?;
    if start_row > end_row || start_col > end_col {
        return Err(invalid("the start is after the end"));
    }
    let rows = (*start_row, 0)..=(*end_row, u32::MAX);
    Ok(wb.sheets[at]
        .cells
        .range(rows)
        .filter(|((_, col), cell)| (start_col..=end_col).contains(&col) && has_content(cell))
        .take(MAX_AGENT_ITEMS)
        .map(|(&(row, col), cell)| cell_item(&wb, at, row, col, cell))
        .collect())
}

pub(super) fn search(bytes: &[u8], hits: &mut Hits) -> Reply<()> {
    let wb = open(bytes)?;
    for (at, sheet) in wb.sheets.iter().enumerate() {
        hits.look_in(&sheet_path(at).at(Axis::Name, 0), &sheet.name);
        for (&(row, col), cell) in &sheet.cells {
            if hits.full() {
                return Ok(());
            }
            if !cell.value.is_empty() {
                let text = wb.format_cell_value(&cell.value, cell.style_id);
                hits.look_in(&cell_path(at, row, col), &text);
            }
        }
    }
    Ok(())
}

pub(super) fn locate(bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
    let CommentTarget::Cells {
        sheet,
        start_row,
        start_col,
        end_row,
        end_col,
    } = target
    else {
        return Err(invalid("comment on cells in this workbook"));
    };
    let wb = open(bytes)?;
    let at = sheet_at(&wb, sheet)?;
    in_grid(*end_row, *end_col)?;
    if start_row > end_row || start_col > end_col {
        return Err(invalid("the start is after the end"));
    }
    Ok(cell_path(at, *start_row, *start_col))
}

pub(super) fn change(bytes: &[u8], edit: &JadawelMutation) -> Reply<EngineEdit> {
    let mut wb = open_to_edit(bytes)?;
    let changes = match edit {
        JadawelMutation::SetCells { sheet, edits } => {
            let at = sheet_to_edit(&wb, sheet)?;
            let old = wb.clone();
            let edits: Vec<(u32, u32, &SeedCellValue)> =
                edits.iter().map(|e| (e.row, e.col, &e.value)).collect();
            write_cells(&mut wb, at, &edits)?;
            cell_changes(&old, &wb)?
        }
        JadawelMutation::ClearRange {
            sheet,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let at = sheet_to_edit(&wb, sheet)?;
            in_grid(*end_row, *end_col)?;
            if start_row > end_row || start_col > end_col {
                return Err(invalid("the start is after the end"));
            }
            let old = wb.clone();
            with_session(&mut wb, |s| {
                s.clear_range(at, *start_row, *start_col, *end_row, *end_col)
            })?;
            cell_changes(&old, &wb)?
        }
        JadawelMutation::InsertRows {
            sheet,
            at_row,
            count,
        } => {
            let at = sheet_to_edit(&wb, sheet)?;
            insert_lines(&mut wb, at, true, *at_row, *count)?
        }
        JadawelMutation::DeleteRows {
            sheet,
            at_row,
            count,
        } => {
            let at = sheet_to_edit(&wb, sheet)?;
            delete_lines(&mut wb, at, true, *at_row, *count)?
        }
        JadawelMutation::InsertCols {
            sheet,
            at_col,
            count,
        } => {
            let at = sheet_to_edit(&wb, sheet)?;
            insert_lines(&mut wb, at, false, *at_col, *count)?
        }
        JadawelMutation::DeleteCols {
            sheet,
            at_col,
            count,
        } => {
            let at = sheet_to_edit(&wb, sheet)?;
            delete_lines(&mut wb, at, false, *at_col, *count)?
        }
        JadawelMutation::AddSheet { name, rtl } => {
            let at = with_session(&mut wb, |s| s.add_sheet(name, *rtl))?;
            vec![UnitChange::new(sheet_path(at), ChangeEffect::Created).moving(1)]
        }
        JadawelMutation::RenameSheet { old_name, new_name } => {
            let at = sheet_at(&wb, old_name)?;
            let old = wb.sheets[at].name.clone();
            with_session(&mut wb, |s| s.rename_sheet(at, new_name))?;
            if wb.sheets[at].name == old {
                Vec::new()
            } else {
                let target = sheet_path(at).at(Axis::Name, 0);
                let change = UnitChange::new(target, ChangeEffect::Changed);
                vec![change.with_before(encode(&Before::Name(old))?)]
            }
        }
    };
    Ok(EngineEdit {
        bytes: save(wb, &changes)?,
        changes,
        before_style: None,
    })
}

fn pick_color(text: &Option<String>, none: &str) -> Reply<Option<Option<Color>>> {
    match text.as_deref() {
        None => Ok(None),
        Some(text) if text == none => Ok(Some(None)),
        Some(text) => match parse_hex_color(text) {
            Some([r, g, b]) => Ok(Some(Some(Color::rgb(r, g, b)))),
            None => Err(invalid("colours are #RRGGBB")),
        },
    }
}

fn cell_patch(patch: &JadawelStylePatch, sheet_rtl: bool) -> Reply<Option<CellPatch>> {
    let order = match patch.direction.as_deref() {
        None => None,
        Some("auto") => Some(0),
        Some("ltr") => Some(1),
        Some("rtl") => Some(2),
        Some(_) => return Err(invalid("direction is rtl, ltr or auto")),
    };
    let rtl = match order {
        Some(1) => false,
        Some(2) => true,
        _ => sheet_rtl,
    };
    let across = match patch.horizontal_align.as_deref() {
        None => None,
        Some("start") if rtl => Some(HorizontalAlign::Right),
        Some("start") => Some(HorizontalAlign::Left),
        Some("end") if rtl => Some(HorizontalAlign::Left),
        Some("end") => Some(HorizontalAlign::Right),
        Some(name) => Some(named(&ACROSS, name).ok_or_else(|| {
            invalid("horizontal_align is general, start, center, end, left, right or justify")
        })?),
    };
    let down = match patch.vertical_align.as_deref() {
        None => None,
        Some(name) => Some(
            named(&DOWN, name).ok_or_else(|| invalid("vertical_align is top, center or bottom"))?,
        ),
    };
    if patch
        .font_size_pt
        .is_some_and(|size| !(1.0..=409.0).contains(&size))
    {
        return Err(invalid("a size is out of range"));
    }
    let format = patch.number_format.as_deref();
    if format.is_some_and(|code| code.is_empty() || !number_format_is_valid(code)) {
        return Err(invalid("the number format can't be read"));
    }
    let general = format.is_some_and(|code| code.eq_ignore_ascii_case("general"));
    let cells = CellPatch {
        bold: patch.bold,
        italic: patch.italic,
        font_size_pt: patch.font_size_pt,
        text_color: pick_color(&patch.text_color_hex, "auto")?,
        fill_color: pick_color(&patch.fill_color_hex, "none")?,
        horizontal_align: across,
        vertical_align: down,
        wrap_text: patch.wrap_text,
        reading_order: order,
        num_fmt_id: general.then_some(0),
        num_fmt_code: format.map(|code| (!general).then(|| code.into())),
        ..CellPatch::default()
    };
    let changes = [
        patch.bold.is_some(),
        patch.italic.is_some(),
        patch.font_size_pt.is_some(),
        patch.text_color_hex.is_some(),
        patch.fill_color_hex.is_some(),
        across.is_some(),
        down.is_some(),
        patch.wrap_text.is_some(),
        order.is_some(),
        format.is_some(),
    ];
    Ok(changes.contains(&true).then_some(cells))
}

fn border_patch(patch: &JadawelStylePatch) -> Reply<Option<BorderPatch>> {
    let ink = pick_color(&patch.border_color_hex, "auto")?;
    let style = match patch.border_style.as_deref() {
        None => None,
        Some(name) => Some(named(&LINES, name).ok_or_else(|| {
            invalid("border_style is none, thin, medium, thick, dashed, dotted, double or hair")
        })?),
    };
    Ok(match (style, ink) {
        (None, None) => None,
        (Some(BorderLineStyle::None), _) => Some(BorderPatch::none()),
        (style, ink) => Some(BorderPatch::all(BorderEdge {
            style: style.unwrap_or(BorderLineStyle::Thin),
            color: ink.flatten(),
        })),
    })
}

fn apply_style(wb: &mut Workbook, sheet: usize, patch: &JadawelStylePatch) -> Reply<()> {
    let JadawelStyleTarget::CellRange {
        start_row,
        start_col,
        end_row,
        end_col,
        ..
    } = &patch.target;
    in_grid(*end_row, *end_col)?;
    if start_row > end_row || start_col > end_col {
        return Err(invalid("the start is after the end"));
    }
    let (height, width) = (end_row - start_row + 1, end_col - start_col + 1);
    let cells = cell_patch(patch, wb.sheets[sheet].right_to_left)?;
    let borders = border_patch(patch)?;
    let area = u64::from(height) * u64::from(width);
    if (cells.is_some() || borders.is_some()) && area > MAX_AGENT_TARGETS as u64 {
        return Err(too_large());
    }
    let sizes = [
        (patch.column_width_px, width, 1_790.0),
        (patch.row_height_px, height, 546.0),
    ];
    for (size, count, most) in sizes {
        if let Some(size) = size {
            if !(4.0..=most).contains(&size) {
                return Err(invalid("a size is out of range"));
            }
            if count as usize > MAX_AGENT_TARGETS {
                return Err(too_large());
            }
        }
    }
    with_session(wb, |s| {
        s.as_one_step(|s| {
            if let Some(cells) = &cells {
                s.set_range_style(sheet, *start_row, *start_col, *end_row, *end_col, cells)?;
            }
            if let Some(borders) = &borders {
                let range = MergedRange::clamped(*start_row, *start_col, *end_row, *end_col);
                s.set_range_borders(sheet, range, borders)?;
            }
            if let Some(px) = patch.column_width_px {
                for col in *start_col..=*end_col {
                    s.set_col_width(sheet, col, px)?;
                }
            }
            if let Some(px) = patch.row_height_px {
                for row in *start_row..=*end_row {
                    s.set_row_height(sheet, row, px)?;
                }
            }
            Ok(())
        })
    })
}

/// The old values of the fields a patch changes.
fn old_style(wb: &Workbook, sheet: usize, patch: &JadawelStylePatch) -> StylePatch {
    let JadawelStyleTarget::CellRange {
        start_row,
        start_col,
        ..
    } = &patch.target;
    let page = &wb.sheets[sheet];
    let id = style_at(page, *start_row, *start_col);
    let look = Look::of(wb, id);
    let hex = |ink: Option<[u8; 4]>, none: &str| {
        ink.map_or_else(|| none.to_owned(), |[r, g, b, _]| hex_color([r, g, b]))
    };
    let mut old = JadawelStylePatch::new(patch.target.clone());
    old.number_format = patch
        .number_format
        .as_ref()
        .map(|_| wb.format_code_for(id).unwrap_or("General").to_owned());
    old.bold = patch.bold.map(|_| look.flags[0]);
    old.italic = patch.italic.map(|_| look.flags[1]);
    old.wrap_text = patch.wrap_text.map(|_| look.flags[4]);
    old.font_size_pt = patch.font_size_pt.map(|_| look.size);
    old.text_color_hex = patch.text_color_hex.as_ref().map(|_| hex(look.ink, "auto"));
    old.fill_color_hex = patch
        .fill_color_hex
        .as_ref()
        .map(|_| hex(look.fill, "none"));
    let (line, ink) = &look.lines[2];
    if patch.border_style.is_some() || patch.border_color_hex.is_some() {
        old.border_style = Some(line.clone());
        old.border_color_hex = Some(hex(*ink, "auto"));
    }
    old.horizontal_align = patch.horizontal_align.as_ref().map(|_| look.across.clone());
    old.vertical_align = patch.vertical_align.as_ref().map(|_| look.down.clone());
    old.direction = patch.direction.as_ref().map(|_| {
        match look.order {
            1 => "ltr",
            2 => "rtl",
            _ => "auto",
        }
        .to_owned()
    });
    old.column_width_px = patch.column_width_px.map(|_| page.col_width_px(*start_col));
    old.row_height_px = patch.row_height_px.map(|_| page.row_height_px(*start_row));
    StylePatch::Jadawel(old)
}

fn size_changes(
    old: &Workbook,
    new: &Workbook,
    sheet: usize,
    rows: bool,
    lines: std::ops::RangeInclusive<u32>,
) -> Reply<Vec<UnitChange>> {
    let own = |wb: &Workbook, line: u32| own_size(&wb.sheets[sheet], rows, line);
    lines
        .filter(|line| own(old, *line) != own(new, *line))
        .map(|line| {
            let before = Before::Size(OldSize {
                look: None,
                ..old_size(old, sheet, rows, line)
            });
            let target = size_path(sheet, rows, line);
            let change = UnitChange::new(target, ChangeEffect::Changed);
            Ok(change.with_before(encode(&before)?))
        })
        .collect()
}

pub(super) fn style(bytes: &[u8], patch: &JadawelStylePatch) -> Reply<EngineEdit> {
    let JadawelStyleTarget::CellRange {
        sheet,
        start_row,
        start_col,
        end_row,
        end_col,
    } = &patch.target;
    let mut wb = open_to_edit(bytes)?;
    let at = sheet_to_edit(&wb, sheet)?;
    let old = wb.clone();
    apply_style(&mut wb, at, patch)?;
    let mut changes = cell_changes(&old, &wb)?;
    if patch.column_width_px.is_some() {
        changes.append(&mut size_changes(
            &old,
            &wb,
            at,
            false,
            *start_col..=*end_col,
        )?);
    }
    if patch.row_height_px.is_some() {
        changes.append(&mut size_changes(
            &old,
            &wb,
            at,
            true,
            *start_row..=*end_row,
        )?);
    }
    Ok(EngineEdit {
        bytes: save(wb, &changes)?,
        changes,
        before_style: Some(old_style(&old, at, patch)),
    })
}

pub(super) fn revert(bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    let mut wb = open_to_edit(bytes)?;
    for step in steps {
        let sheet = step.target.index(Axis::Sheet).ok_or_else(lost)? as usize;
        let page = wb.sheets.get(sheet).ok_or_else(lost)?;
        if page.protected {
            return Err(locked("the sheet is protected"));
        }
        match (step.target.steps(), step.effect) {
            ([_], ChangeEffect::Created) => {
                with_session(&mut wb, |s| s.delete_sheet(sheet))?;
            }
            ([_, (axis @ (Axis::Row | Axis::Col), at)], ChangeEffect::Created) => {
                remove_lines(&mut wb, sheet, *axis == Axis::Row, *at, step.span)?;
            }
            ([_, (axis @ (Axis::Row | Axis::Col), at)], ChangeEffect::Removed) => {
                let Before::Lines(lines) = decode(step)? else {
                    return Err(lost());
                };
                let rows = *axis == Axis::Row;
                restore_lines(&mut wb, sheet, rows, (*at, step.span), &lines)?;
            }
            (path, ChangeEffect::Changed) => match (decode::<Before>(step)?, path) {
                (Before::Cell(before), [_, (Axis::Row, row), (Axis::Col, col)]) => {
                    restore_cell(&mut wb, sheet, (*row, *col), &before)?;
                }
                (Before::Size(before), [_, (axis, at), (Axis::Size, _)]) => {
                    restore_size(&mut wb, sheet, *axis == Axis::Row, *at, &before);
                }
                (Before::Name(name), [_, (Axis::Name, _)]) => {
                    with_session(&mut wb, |s| s.rename_sheet(sheet, &name))?;
                }
                _ => return Err(lost()),
            },
            _ => return Err(lost()),
        }
    }
    save(wb, &[])
}

/// What a sheet has besides its cells.
fn sheet_look(sheet: &Sheet) -> String {
    let mut merges: Vec<String> = sheet
        .merged_cells
        .iter()
        .map(|m| {
            format!(
                "{},{},{},{}",
                m.start_row, m.start_col, m.end_row, m.end_col
            )
        })
        .collect();
    merges.sort();
    let tables: Vec<String> = sheet
        .tables
        .iter()
        .map(|t| format!("{}{:?}", t.name, t.range))
        .collect();
    let notes: Vec<String> = sheet
        .comments
        .iter()
        .map(|(at, text)| format!("{at:?}{text}"))
        .collect();
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        sheet.right_to_left,
        merges.join(";"),
        tables.join(";"),
        notes.join(";"),
        sheet.images.len(),
        sheet.charts.len(),
        sheet.sparklines.len(),
    )
}

pub(super) fn units(bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    let wb = open(bytes)?;
    let mut looks: HashMap<usize, String> = HashMap::new();
    let mut units = Vec::new();
    for (at, sheet) in wb.sheets.iter().enumerate() {
        let mut inner = vec![unit(sheet_path(at).at(Axis::Name, 0), &sheet.name)];
        let filled = arrays(sheet);
        for (&(row, col), cell) in &sheet.cells {
            if is_result(&filled, row, col) {
                continue;
            }
            let look = looks.entry(cell.style_id).or_insert_with(|| {
                let style = wb.style(cell.style_id);
                let place = &style.alignment;
                format!(
                    "{}|{}|{}|{}|{}|{}|{}|{}",
                    seen(&wb, cell.style_id),
                    style.font.family,
                    style.fill.has_other_fill,
                    place.indent,
                    place.text_rotation,
                    place.shrink_to_fit,
                    style.unlocked,
                    style.checkbox,
                )
            });
            let typed = content_text(Some(cell));
            if typed.is_empty() && cell.style_id == 0 {
                continue;
            }
            let link = cell.hyperlink.as_ref().map_or("", |link| &*link.target);
            let look = format!("{typed}\u{1}{link}\u{1}{look}");
            inner.push(unit(cell_path(at, row, col), &look));
        }
        let lines = sheet.rows.keys().map(|row| (true, *row));
        for (rows, line) in lines.chain(sheet.columns.keys().map(|col| (false, *col))) {
            let (px, hidden) = own_size(sheet, rows, line);
            if px.is_some() || hidden {
                let look = format!("{:.0}|{hidden}", px.unwrap_or(-1.0));
                inner.push(unit(size_path(at, rows, line), &look));
            }
        }
        let mut whole = sheet_look(sheet);
        for part in &inner {
            let _ = write!(whole, "\u{2}{}={}", part.target, part.digest);
        }
        units.push(unit(sheet_path(at), &whole));
        units.append(&mut inner);
    }
    Ok(units)
}

pub(super) fn package(bytes: &[u8], ext: &str) -> Reply<Vec<u8>> {
    let wb = parse_bytes(
        bytes,
        Some(&format!("workbook.{ext}")),
        &SecurityLimits::default(),
    )
    .map_err(failed)?;
    if !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated) {
        return Err(too_large());
    }
    write_xlsx(&wb).map_err(failed)
}
pub(super) fn converted(bytes: &[u8], ext: &str) -> Reply<Vec<u8>> {
    use jadawel_core::write::{write_delimited, CsvExportOptions};
    let wb = open_to_edit(bytes)?;
    if ext == "ods" {
        return jadawel_core::write_ods(&wb).map_err(failed);
    }
    if wb.sheets.len() != 1 {
        return Err(not_kept());
    }
    write_delimited(
        &wb,
        0,
        CsvExportOptions {
            delimiter: if ext == "tsv" { b'\t' } else { b',' },
            neutralize_formula_injection: true,
            ..Default::default()
        },
    )
    .map_err(failed)
}
