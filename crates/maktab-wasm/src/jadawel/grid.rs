//! Virtualized grid projection, axis ID mapping, hit-testing and Excel-compatible
//! relative formula fill for the Jadawel WASM worker.

use jadawel_core::formula::RecalcReport;
use jadawel_core::layout::{DisplayList, GridLayout, SelectionRange, Viewport as CoreViewport};
use jadawel_core::model::{CellError, CellValue, Sheet, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::write::col_index_to_letters;
use maktab_protocol::web::frame::Viewport as WireViewport;
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, CellSpan, CellSummary, CellValueState, ColId, GridHit, GridPatch,
    GridViewport, RecalcStatus, RowId, SheetId, SheetTabSummary, MAX_CELL_SUMMARY_TEXT_BYTES,
    MAX_GRID_PATCH_CELLS, MAX_SHEETS_SUMMARY, MAX_SHEET_NAME_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use std::collections::BTreeSet;

/// Fixed per-side overscan projected into the accessible virtual grid DOM.
pub const OVERSCAN_ROWS: u32 = 2;
pub const OVERSCAN_COLS: u32 = 2;

/// Maximum cells rewritten in a single `FillRange` operation.
pub const MAX_FILL_CELLS: usize = 10_000;

/// Session-scoped mapping from stable [`SheetId`] values to live engine sheet indices.
#[derive(Debug, Clone, Default)]
pub struct SheetIdMap {
    /// Entry `i` holds the stable `SheetId` of engine sheet index `i`.
    ids: Vec<SheetId>,
}

impl SheetIdMap {
    pub fn from_sheet_count(count: usize) -> Self {
        let ids = (0..count).map(|i| SheetId((i as u32) + 1)).collect();
        Self { ids }
    }

    pub fn index_of(&self, id: SheetId) -> Option<usize> {
        self.ids.iter().position(|&entry| entry == id)
    }

    pub fn id_of(&self, index: usize) -> Option<SheetId> {
        self.ids.get(index).copied()
    }

    pub fn first_id(&self) -> SheetId {
        self.ids.first().copied().unwrap_or(SheetId(1))
    }

    pub fn resolve_cell(&self, at: CellRef) -> Result<(usize, u32, u32), WebErrorCode> {
        let sheet_idx = self.index_of(at.sheet).ok_or(WebErrorCode::Conflict)?;
        if at.row.0 >= MAX_EXCEL_ROWS || at.col.0 >= MAX_EXCEL_COLS {
            return Err(WebErrorCode::Conflict);
        }
        Ok((sheet_idx, at.row.0, at.col.0))
    }
}

/// Build the appropriate [`GridLayout`] for a sheet (`for_editor` when editable and
/// unprotected; `for_sheet` for read-only viewing).
pub fn build_layout(sheet: &Sheet, editable: bool) -> GridLayout {
    if editable && !sheet.protected {
        GridLayout::for_editor(sheet)
    } else {
        GridLayout::for_sheet(sheet)
    }
}

/// Convert a wire [`GridViewport`] into a clamped [`CoreViewport`] (`zoom` in `0.25..=4.0`).
pub fn to_core_viewport(vp: &GridViewport) -> CoreViewport {
    let zoom = (f64::from(vp.zoom_q) / f64::from(WireViewport::UNIT_SCALE)) as f32;
    CoreViewport {
        width: vp.width_px.max(1) as f32,
        height: vp.height_px.max(1) as f32,
        scroll_x: f64::from(vp.scroll_x),
        scroll_y: f64::from(vp.scroll_y),
        zoom: zoom.clamp(0.25, 4.0),
        show_headers: true,
        selection: Some(SelectionRange {
            anchor_row: vp.sel_anchor_row,
            anchor_col: vp.sel_anchor_col,
            focus_row: vp.sel_focus_row,
            focus_col: vp.sel_focus_col,
        }),
        find_matches: Vec::new(),
        current_find_match: None,
    }
}

/// Format the raw formula-bar input for `(row, col)`: formulas include their leading `=`.
pub fn cell_raw_input(sheet: &Sheet, row: u32, col: u32) -> String {
    let Some(cell) = sheet.get_cell(row, col) else {
        return String::new();
    };
    if let Some(formula) = &cell.formula {
        let mut out = String::with_capacity(formula.len() + 1);
        out.push('=');
        out.push_str(formula);
        out
    } else {
        cell.value.to_plain_string()
    }
}

/// Determine whether a cell's value is literal, freshly calculated, cached, unsupported,
/// circular, limit-hit, or another error.
pub fn cell_value_state(
    sheet_idx: usize,
    row: u32,
    col: u32,
    sheet: &Sheet,
    recalc: &RecalcReport,
    cache_only: bool,
) -> CellValueState {
    let Some(cell) = sheet.get_cell(row, col) else {
        return CellValueState::Literal;
    };
    if cell.formula.is_none() {
        return match cell.value {
            CellValue::Error(CellError::Circular) => CellValueState::Circular,
            CellValue::Error(CellError::Limit) => CellValueState::Limit,
            CellValue::Error(_) => CellValueState::Error,
            _ => CellValueState::Literal,
        };
    }
    if cache_only {
        return CellValueState::Cached;
    }
    let coord = (sheet_idx, row, col);
    if recalc.circular_coords.contains(&coord)
        || matches!(cell.value, CellValue::Error(CellError::Circular))
    {
        return CellValueState::Circular;
    }
    if recalc.timed_out_coords.contains(&coord) {
        return if matches!(cell.value, CellValue::Error(CellError::Limit)) {
            CellValueState::Limit
        } else {
            CellValueState::Cached
        };
    }
    if recalc.unsupported_coords.contains(&coord) {
        return CellValueState::Unsupported;
    }
    if recalc.evaluated_coords.contains(&coord) {
        return match cell.value {
            CellValue::Error(CellError::Limit) => CellValueState::Limit,
            CellValue::Error(_) => CellValueState::Error,
            _ => CellValueState::Calculated,
        };
    }
    match cell.value {
        CellValue::Error(CellError::Limit) => CellValueState::Limit,
        CellValue::Error(CellError::Name) => CellValueState::Unsupported,
        CellValue::Error(_) => CellValueState::Error,
        _ => CellValueState::Cached,
    }
}

pub fn recalc_status(report: &RecalcReport, cache_only: bool) -> RecalcStatus {
    RecalcStatus {
        evaluated: report.evaluated_cells.min(u32::MAX as usize) as u32,
        circular: report.circular_cells.min(u32::MAX as usize) as u32,
        unsupported: report.unsupported_cells.min(u32::MAX as usize) as u32,
        timed_out: report.timed_out,
        incomplete: report.incomplete(),
        cache_only,
    }
}

pub fn merge_span_at(layout: &GridLayout, row: u32, col: u32) -> Option<CellSpan> {
    let m = layout.merged_range_at(row, col)?;
    Some(CellSpan {
        row_span: m.end_row.saturating_sub(m.start_row).saturating_add(1),
        col_span: m.end_col.saturating_sub(m.start_col).saturating_add(1),
    })
}

fn truncate_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn text_has_rtl(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch as u32,
            0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF
        )
    })
}

/// Summarize one sheet tab with its layout dimensions and freeze/protection flags.
pub fn sheet_tab_summary(
    id: SheetId,
    index: usize,
    sheet: &Sheet,
    editable: bool,
) -> SheetTabSummary {
    let layout = build_layout(sheet, editable);
    SheetTabSummary {
        id,
        index: index as u32,
        name: truncate_utf8(sheet.name.clone(), MAX_SHEET_NAME_BYTES),
        rtl: sheet.right_to_left,
        protected: sheet.protected,
        truncated: sheet.truncated,
        frozen_rows: sheet.freeze_panes.frozen_rows,
        frozen_cols: sheet.freeze_panes.frozen_cols,
        row_count: layout.extent_rows(),
        col_count: layout.extent_cols(),
        total_width_px: layout.total_width().clamp(0.0, f64::from(u32::MAX)) as u32,
        total_height_px: layout.total_height().clamp(0.0, f64::from(u32::MAX)) as u32,
        header_col_width: layout.header_col_width().round().clamp(0.0, 65535.0) as u16,
        header_row_height: layout.header_row_height().round().clamp(0.0, 65535.0) as u16,
    }
}

/// Summarize every sheet in the workbook (capped at [`MAX_SHEETS_SUMMARY`]).
pub fn all_sheet_summaries(
    wb: &Workbook,
    ids: &SheetIdMap,
    editable: bool,
) -> Vec<SheetTabSummary> {
    wb.sheets
        .iter()
        .enumerate()
        .take(MAX_SHEETS_SUMMARY)
        .filter_map(|(idx, sheet)| {
            let id = ids.id_of(idx)?;
            Some(sheet_tab_summary(id, idx, sheet, editable))
        })
        .collect()
}

/// Hit-test viewport CSS coordinates using the exact same layout and viewport geometry
/// as display-list generation, resolving merged cells to their top-left anchor.
#[allow(clippy::too_many_arguments)]
pub fn hit_test_grid(
    wb: &Workbook,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    vp: &GridViewport,
    x_px: i32,
    y_px: i32,
    recalc: &RecalcReport,
    cache_only: bool,
) -> GridHit {
    let sheet = &wb.sheets[sheet_idx];
    let core_vp = to_core_viewport(vp);
    let Some((row, col)) = layout.hit_test(x_px as f32, y_px as f32, &core_vp) else {
        return GridHit {
            hit: None,
            row_index: 0,
            col_index: 0,
            merge: None,
            raw: String::new(),
            display: String::new(),
            is_formula: false,
            state: CellValueState::Literal,
            in_frozen_row: false,
            in_frozen_col: false,
        };
    };
    let cell_ref = CellRef {
        sheet: sheet_id,
        row: RowId(row),
        col: ColId(col),
    };
    let display = truncate_utf8(
        sheet.formatted_cell_text(row, col, wb),
        MAX_CELL_SUMMARY_TEXT_BYTES,
    );
    let is_formula = sheet
        .get_cell(row, col)
        .is_some_and(|c| c.formula.is_some());
    GridHit {
        hit: Some(cell_ref),
        row_index: row,
        col_index: col,
        merge: merge_span_at(layout, row, col),
        raw: cell_raw_input(sheet, row, col),
        display,
        is_formula,
        state: cell_value_state(sheet_idx, row, col, sheet, recalc, cache_only),
        in_frozen_row: row < sheet.freeze_panes.frozen_rows,
        in_frozen_col: col < sheet.freeze_panes.frozen_cols,
    }
}

/// Inspect one cell for formula bar hydration, resolving merged followers to their anchor.
#[allow(clippy::too_many_arguments)]
pub fn cell_detail_at(
    wb: &Workbook,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    row: u32,
    col: u32,
    recalc: &RecalcReport,
    cache_only: bool,
) -> CellDetail {
    let sheet = &wb.sheets[sheet_idx];
    let (r, c) = layout
        .merged_range_at(row, col)
        .map_or((row, col), |m| (m.start_row, m.start_col));
    let display = truncate_utf8(
        sheet.formatted_cell_text(r, c, wb),
        MAX_CELL_SUMMARY_TEXT_BYTES,
    );
    let is_formula = sheet
        .get_cell(r, c)
        .is_some_and(|cell| cell.formula.is_some());
    CellDetail {
        at: CellRef {
            sheet: sheet_id,
            row: RowId(r),
            col: ColId(c),
        },
        row_index: r,
        col_index: c,
        raw: cell_raw_input(sheet, r, c),
        display,
        is_formula,
        state: cell_value_state(sheet_idx, r, c, sheet, recalc, cache_only),
        protected: sheet.protected,
        merge: merge_span_at(layout, r, c),
    }
}

/// Project only the visible area plus 2 rows/cols of overscan per side, frozen headers,
/// and the active cell (always mounted for focus preservation), capped at
/// [`MAX_GRID_PATCH_CELLS`].
#[allow(clippy::too_many_arguments)]
pub fn project_grid_patch(
    wb: &Workbook,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    dl: &DisplayList,
    active_row: u32,
    active_col: u32,
    recalc: &RecalcReport,
    cache_only: bool,
    can_undo: bool,
    can_redo: bool,
    fingerprint: [u8; 32],
) -> GridPatch {
    let sheet = &wb.sheets[sheet_idx];
    let max_row = layout.extent_rows().saturating_sub(1);
    let max_col = layout.extent_cols().saturating_sub(1);
    let (active_r, active_c) = layout
        .merged_range_at(active_row.min(max_row), active_col.min(max_col))
        .map_or((active_row.min(max_row), active_col.min(max_col)), |m| {
            (m.start_row, m.start_col)
        });

    let (vis_r0, vis_r1) = dl.visible_row_range;
    let (vis_c0, vis_c1) = dl.visible_col_range;
    let over_r0 = vis_r0.saturating_sub(OVERSCAN_ROWS);
    let over_r1 = vis_r1.saturating_add(OVERSCAN_ROWS).min(max_row);
    let over_c0 = vis_c0.saturating_sub(OVERSCAN_COLS);
    let over_c1 = vis_c1.saturating_add(OVERSCAN_COLS).min(max_col);

    // Collect bounded visible row and column indices (skipping hidden rows/cols).
    let mut rows = BTreeSet::new();
    let frozen_rows = sheet
        .freeze_panes
        .frozen_rows
        .min(16)
        .min(layout.extent_rows());
    for r in 0..frozen_rows {
        if !sheet.is_row_hidden(r) {
            rows.insert(r);
        }
    }
    for r in over_r0..=over_r1 {
        if !sheet.is_row_hidden(r) {
            rows.insert(r);
        }
        if rows.len() >= 64 {
            break;
        }
    }
    rows.insert(active_r);

    let mut cols = BTreeSet::new();
    let frozen_cols = sheet
        .freeze_panes
        .frozen_cols
        .min(16)
        .min(layout.extent_cols());
    for c in 0..frozen_cols {
        if !sheet.is_col_hidden(c) {
            cols.insert(c);
        }
    }
    for c in over_c0..=over_c1 {
        if !sheet.is_col_hidden(c) {
            cols.insert(c);
        }
        if cols.len() >= 32 {
            break;
        }
    }
    cols.insert(active_c);

    let mut cells = Vec::new();
    let mut seen_anchors = BTreeSet::new();
    let mut active_included = false;
    let mut truncated = dl.cells_truncated;

    // Reserve one slot so the active cell is always projected even at capacity.
    let soft_cap = MAX_GRID_PATCH_CELLS.saturating_sub(1);
    'outer: for &r in &rows {
        for &c in &cols {
            let (ar, ac, merge) = match layout.merged_range_at(r, c) {
                Some(m) => (
                    m.start_row,
                    m.start_col,
                    Some(CellSpan {
                        row_span: m.end_row.saturating_sub(m.start_row).saturating_add(1),
                        col_span: m.end_col.saturating_sub(m.start_col).saturating_add(1),
                    }),
                ),
                None => (r, c, None),
            };
            if !seen_anchors.insert((ar, ac)) {
                continue;
            }
            if cells.len() >= soft_cap && (ar, ac) != (active_r, active_c) {
                truncated = true;
                break 'outer;
            }
            if (ar, ac) == (active_r, active_c) {
                active_included = true;
            }
            cells.push(make_cell_summary(
                wb, sheet_id, sheet_idx, ar, ac, merge, recalc, cache_only,
            ));
        }
    }

    if !active_included {
        let merge = merge_span_at(layout, active_r, active_c);
        cells.push(make_cell_summary(
            wb, sheet_id, sheet_idx, active_r, active_c, merge, recalc, cache_only,
        ));
    }

    let active_display = truncate_utf8(
        sheet.formatted_cell_text(active_r, active_c, wb),
        MAX_CELL_SUMMARY_TEXT_BYTES,
    );
    let active_is_formula = sheet
        .get_cell(active_r, active_c)
        .is_some_and(|c| c.formula.is_some());

    GridPatch {
        sheet: sheet_id,
        rtl: sheet.right_to_left,
        protected: sheet.protected,
        active: CellRef {
            sheet: sheet_id,
            row: RowId(active_r),
            col: ColId(active_c),
        },
        active_row_index: active_r,
        active_col_index: active_c,
        active_raw: cell_raw_input(sheet, active_r, active_c),
        active_display,
        active_is_formula,
        active_state: cell_value_state(sheet_idx, active_r, active_c, sheet, recalc, cache_only),
        active_merge: merge_span_at(layout, active_r, active_c),
        visible_row_start: vis_r0,
        visible_row_end: vis_r1,
        visible_col_start: vis_c0,
        visible_col_end: vis_c1,
        frozen_rows: sheet.freeze_panes.frozen_rows,
        frozen_cols: sheet.freeze_panes.frozen_cols,
        total_rows: layout.extent_rows(),
        total_cols: layout.extent_cols(),
        total_width_px: layout.total_width().clamp(0.0, f64::from(u32::MAX)) as u32,
        total_height_px: layout.total_height().clamp(0.0, f64::from(u32::MAX)) as u32,
        cells,
        recalc: recalc_status(recalc, cache_only),
        can_undo,
        can_redo,
        cells_truncated: truncated,
        fingerprint,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_cell_summary(
    wb: &Workbook,
    sheet_id: SheetId,
    sheet_idx: usize,
    row: u32,
    col: u32,
    merge: Option<CellSpan>,
    recalc: &RecalcReport,
    cache_only: bool,
) -> CellSummary {
    let sheet = &wb.sheets[sheet_idx];
    let display = truncate_utf8(
        sheet.formatted_cell_text(row, col, wb),
        MAX_CELL_SUMMARY_TEXT_BYTES,
    );
    let is_formula = sheet
        .get_cell(row, col)
        .is_some_and(|c| c.formula.is_some());
    let rtl = if is_formula {
        false
    } else if display.is_empty() {
        sheet.right_to_left
    } else {
        text_has_rtl(&display)
    };
    CellSummary {
        at: CellRef {
            sheet: sheet_id,
            row: RowId(row),
            col: ColId(col),
        },
        row_index: row,
        col_index: col,
        display,
        is_formula,
        state: cell_value_state(sheet_idx, row, col, sheet, recalc, cache_only),
        rtl,
        merge,
    }
}

/// Translate relative A1 cell references in a formula by `(dr, dc)` for Excel-compatible
/// fill operations while preserving `$` absolute markers and quoted strings/sheet names.
pub fn shift_formula_for_fill(raw: &str, dr: i64, dc: i64) -> String {
    if !raw.starts_with('=') || (dr == 0 && dc == 0) {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len() + 8);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Preserve double-quoted strings and single-quoted sheet names verbatim.
        if b == b'"' || b == b'\'' {
            let quote = b;
            out.push(quote as char);
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                if c == quote {
                    out.push(quote as char);
                    i += 1;
                    if i < bytes.len() && bytes[i] == quote {
                        out.push(quote as char);
                        i += 1;
                        continue;
                    }
                    break;
                }
                let ch = raw[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }

        // Check for optional `$` + 1..=3 ASCII letters + optional `$` + digits not preceded
        // by an identifier char and not followed by `(` (function call) or identifier char.
        let prev_ident = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'.');
        if !prev_ident && (b == b'$' || b.is_ascii_alphabetic()) {
            if let Some((end, replacement)) = try_shift_a1_token(raw, i, dr, dc) {
                out.push_str(&replacement);
                i = end;
                continue;
            }
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn try_shift_a1_token(raw: &str, start: usize, dr: i64, dc: i64) -> Option<(usize, String)> {
    let bytes = raw.as_bytes();
    let mut p = start;
    let abs_col = if p < bytes.len() && bytes[p] == b'$' {
        p += 1;
        true
    } else {
        false
    };
    let col_start = p;
    while p < bytes.len() && bytes[p].is_ascii_alphabetic() {
        p += 1;
    }
    let col_len = p - col_start;
    if col_len == 0 || col_len > 3 {
        return None;
    }
    let abs_row = if p < bytes.len() && bytes[p] == b'$' {
        p += 1;
        true
    } else {
        false
    };
    let row_start = p;
    while p < bytes.len() && bytes[p].is_ascii_digit() {
        p += 1;
    }
    if p == row_start {
        return None;
    }
    // Reject function calls (`LOG10(`), identifiers (`A1_foo`), or sheet prefixes (`Sheet1!`).
    if p < bytes.len()
        && (bytes[p] == b'('
            || bytes[p] == b'!'
            || bytes[p].is_ascii_alphanumeric()
            || bytes[p] == b'_'
            || bytes[p] == b'.')
    {
        return None;
    }

    let col_idx = letters_to_col_index(&raw[col_start..col_start + col_len])?;
    let row_1based: i64 = raw[row_start..p].parse().ok()?;
    if row_1based < 1 || row_1based > i64::from(MAX_EXCEL_ROWS) {
        return None;
    }
    let new_col = if abs_col {
        i64::from(col_idx)
    } else {
        i64::from(col_idx) + dc
    };
    let new_row = if abs_row { row_1based } else { row_1based + dr };
    if new_col < 0
        || new_col >= i64::from(MAX_EXCEL_COLS)
        || new_row < 1
        || new_row > i64::from(MAX_EXCEL_ROWS)
    {
        return Some((p, "#REF!".to_owned()));
    }
    let mut out = String::new();
    if abs_col {
        out.push('$');
    }
    out.push_str(&col_index_to_letters(new_col as u32));
    if abs_row {
        out.push('$');
    }
    out.push_str(&new_row.to_string());
    Some((p, out))
}

fn letters_to_col_index(letters: &str) -> Option<u32> {
    let mut acc: u32 = 0;
    for b in letters.bytes() {
        let up = b.to_ascii_uppercase();
        if !up.is_ascii_uppercase() {
            return None;
        }
        acc = acc.checked_mul(26)?.checked_add(u32::from(up - b'A') + 1)?;
    }
    let idx = acc.checked_sub(1)?;
    (idx < MAX_EXCEL_COLS).then_some(idx)
}
