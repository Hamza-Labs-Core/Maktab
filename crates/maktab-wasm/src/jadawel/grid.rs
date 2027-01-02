//! Virtualized grid projection, axis ID mapping, hit-testing and Excel-compatible
//! relative formula fill for the Jadawel WASM worker.

use jadawel_core::formula::RecalcReport;
use jadawel_core::layout::{DisplayList, GridLayout, SelectionRange, Viewport as CoreViewport};
use jadawel_core::model::{
    CellError, CellValue, MergedRange, Sheet, Workbook, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::{EditSession, OldResult};
use maktab_protocol::web::frame::Viewport as WireViewport;
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, CellSpan, CellSummary, CellValueState, ColId, GridHit, GridNavDirection,
    GridPatch, GridRange, GridViewport, RecalcStatus, RowId, SheetId, SheetTabSummary, StaleReason,
    MAX_CELL_SUMMARY_TEXT_BYTES, MAX_GRID_PATCH_CELLS, MAX_SHEETS_SUMMARY, MAX_SHEET_NAME_BYTES,
    MAX_STALE_NAME_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use std::collections::BTreeSet;

/// Fixed per-side overscan projected into the accessible virtual grid DOM.
pub const OVERSCAN_ROWS: u32 = 2;
pub const OVERSCAN_COLS: u32 = 2;

/// Maximum cells rewritten in a single batched `FillRange` operation.
pub const MAX_FILL_CELLS: usize = jadawel_core::edit::MAX_RANGE_EDIT_CELLS;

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
        ..CoreViewport::default()
    }
}

/// The text to edit for `(row, col)`, as Jadawel's own formula bar writes it:
/// - formulas start with `=`; dates, times and percentages are written the way they are typed;
/// - text starts with `'` when its style has `quotePrefix`, or when the engine would read it
///   as something else if it were typed back without one;
/// - a formula that its protected sheet hides gives nothing, as in Excel. The cell still shows
///   its result, and the sheet takes no edits that could replace the formula.
pub fn cell_raw_input(wb: &Workbook, sheet: &Sheet, row: u32, col: u32) -> String {
    let Some(cell) = sheet.get_cell(row, col) else {
        return String::new();
    };
    if sheet.hides_formula(wb, cell) {
        return String::new();
    }
    let text = wb.input_text(cell);
    let is_text =
        cell.formula.is_none() && matches!(cell.value, CellValue::Text(_) | CellValue::RichText(_));
    if is_text && (wb.style(cell.style_id).quote_prefix || wb.text_needs_quote_prefix(&text)) {
        format!("'{text}")
    } else {
        text
    }
}

/// The cell with the formula whose result may be out of date here, and why. The cells that
/// this formula fills are included, and so is what a saved file says about its results.
fn old_result(
    edit: &EditSession,
    sheet_idx: usize,
    row: u32,
    col: u32,
) -> Option<((usize, u32, u32), &OldResult)> {
    let old = &edit.recalc_report().old_results;
    if old.is_empty() {
        return None;
    }
    let cell = edit.workbook().sheets.get(sheet_idx)?.get_cell(row, col)?;
    if cell.formula.is_some() {
        // No other formula fills this cell. The engine would look for one all the same, and
        // go through every formula above it.
        let at = (sheet_idx, row, col);
        return old.get(&at).map(|why| (at, why));
    }
    edit.old_result(sheet_idx, row, col)
}

/// Whether the sheet hides the formula that this cell's value is from. The engine marks each
/// cell of an older array formula for itself, and only the first one holds the formula.
fn is_formula_hidden(wb: &Workbook, sheet: &Sheet, row: u32, col: u32) -> bool {
    if !sheet.protected {
        return false;
    }
    let here = sheet.get_cell(row, col);
    let owner = here.filter(|cell| cell.formula.is_some()).or_else(|| {
        sheet.cells.busy().map(|(_, cell)| cell).find(|cell| {
            let fills = |area: MergedRange| area.contains(row, col);
            cell.formula.is_some() && cell.array_range.is_some_and(fills)
        })
    });
    // Without the formula nobody knows whether it may be told.
    owner.is_none_or(|cell| sheet.hides_formula(wb, cell))
}

/// Why a result may be out of date, for the user. Nothing of a hidden formula is told.
fn stale_reason(
    edit: &EditSession,
    ids: &SheetIdMap,
    sheet_idx: usize,
    row: u32,
    col: u32,
) -> Option<StaleReason> {
    let (at, why) = old_result(edit, sheet_idx, row, col)?;
    let wb = edit.workbook();
    let sheet = wb.sheets.get(at.0)?;
    if is_formula_hidden(wb, sheet, at.1, at.2) {
        return Some(StaleReason::Formula);
    }
    let named = |name: &str| truncate_utf8(name.to_owned(), MAX_STALE_NAME_BYTES);
    Some(match why {
        // The name without what a file puts before newer functions.
        OldResult::Function(name) => {
            let name = name.strip_prefix("_xlfn.").unwrap_or(name);
            StaleReason::Function(named(name.strip_prefix("_xlws.").unwrap_or(name)))
        }
        OldResult::Name(name) => StaleReason::Name(named(name)),
        OldResult::OtherFile => StaleReason::OtherFile,
        OldResult::TooLarge => StaleReason::TooLarge,
        OldResult::Reads((sheet, row, col)) => match ids.id_of(*sheet) {
            Some(SheetId(sheet)) => StaleReason::Reads(CellRef::new(sheet, *row, *col)),
            None => StaleReason::Formula,
        },
        _ => StaleReason::Formula,
    })
}

/// Determine whether a cell's value is out of date, literal, freshly calculated, cached,
/// unsupported, circular, limit-hit, or another error.
fn cell_value_state(
    edit: &EditSession,
    sheet_idx: usize,
    row: u32,
    col: u32,
    cache_only: bool,
) -> CellValueState {
    // First of all: such a value can also be a fresh result of an old one, or have no
    // formula of its own.
    if old_result(edit, sheet_idx, row, col).is_some() {
        return CellValueState::Stale;
    }
    let sheet = &edit.workbook().sheets[sheet_idx];
    let recalc = edit.recalc_report();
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
            CellValue::Error(CellError::Unknown) => CellValueState::Unsupported,
            CellValue::Error(_) => CellValueState::Error,
            _ => CellValueState::Calculated,
        };
    }
    match cell.value {
        CellValue::Error(CellError::Limit) => CellValueState::Limit,
        CellValue::Error(CellError::Name | CellError::Unknown) => CellValueState::Unsupported,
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
        stale: !report.old_results.is_empty(),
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
    edit: &EditSession,
    ids: &SheetIdMap,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    vp: &GridViewport,
    x_px: i32,
    y_px: i32,
    cache_only: bool,
) -> GridHit {
    let wb = edit.workbook();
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
            stale: None,
            in_frozen_row: false,
            in_frozen_col: false,
        };
    };
    let (row, col) = layout
        .merged_range_at(row, col)
        .map_or((row, col), |m| (m.start_row, m.start_col));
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
        raw: cell_raw_input(wb, sheet, row, col),
        display,
        is_formula,
        state: cell_value_state(edit, sheet_idx, row, col, cache_only),
        stale: stale_reason(edit, ids, sheet_idx, row, col),
        in_frozen_row: row < sheet.freeze_panes.frozen_rows,
        in_frozen_col: col < sheet.freeze_panes.frozen_cols,
    }
}

/// Inspect one cell for formula bar hydration, resolving merged followers to their anchor.
#[allow(clippy::too_many_arguments)]
pub fn cell_detail_at(
    edit: &EditSession,
    ids: &SheetIdMap,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    row: u32,
    col: u32,
    cache_only: bool,
) -> CellDetail {
    let wb = edit.workbook();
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
        raw: cell_raw_input(wb, sheet, r, c),
        display,
        is_formula,
        state: cell_value_state(edit, sheet_idx, r, c, cache_only),
        stale: stale_reason(edit, ids, sheet_idx, r, c),
        protected: sheet.protected,
        merge: merge_span_at(layout, r, c),
    }
}

/// Project only the visible area plus 2 rows/cols of overscan per side, frozen headers,
/// and the active cell (always mounted for focus preservation), capped at
/// [`MAX_GRID_PATCH_CELLS`].
#[allow(clippy::too_many_arguments)]
pub fn project_grid_patch(
    edit: &EditSession,
    ids: &SheetIdMap,
    sheet_id: SheetId,
    sheet_idx: usize,
    layout: &GridLayout,
    dl: &DisplayList,
    active_row: u32,
    active_col: u32,
    cache_only: bool,
    fingerprint: [u8; 32],
    nav_epoch: u32,
    nav_seq: u64,
    selection: GridRange,
) -> GridPatch {
    let wb = edit.workbook();
    let recalc = edit.recalc_report();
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
    let mut truncated = dl.cells_truncated;
    for r in over_r0..=over_r1 {
        if !sheet.is_row_hidden(r) {
            if rows.len() >= 64 && !rows.contains(&r) {
                truncated = true;
                break;
            }
            rows.insert(r);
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
            if cols.len() >= 32 && !cols.contains(&c) {
                truncated = true;
                break;
            }
            cols.insert(c);
        }
    }
    cols.insert(active_c);

    let mut cells = Vec::new();
    let mut seen_anchors = BTreeSet::new();
    let mut active_included = false;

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
                edit, sheet_id, sheet_idx, ar, ac, merge, cache_only,
            ));
        }
    }

    if !active_included {
        let merge = merge_span_at(layout, active_r, active_c);
        cells.push(make_cell_summary(
            edit, sheet_id, sheet_idx, active_r, active_c, merge, cache_only,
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
        active_raw: cell_raw_input(wb, sheet, active_r, active_c),
        active_display,
        active_is_formula,
        active_state: cell_value_state(edit, sheet_idx, active_r, active_c, cache_only),
        active_stale: stale_reason(edit, ids, sheet_idx, active_r, active_c),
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
        can_undo: edit.can_undo(),
        can_redo: edit.can_redo(),
        cells_truncated: truncated,
        fingerprint,
        nav_epoch,
        nav_seq,
        selection,
        has_merges: !sheet.merged_cells.is_empty(),
        stale_here: recalc
            .old_results
            .range((sheet_idx, 0, 0)..(sheet_idx + 1, 0, 0))
            .next()
            .is_some(),
    }
}

fn cell_is_populated(sheet: &Sheet, row: u32, col: u32) -> bool {
    sheet
        .get_cell(row, col)
        .is_some_and(|c| c.formula.is_some() || !c.value.is_empty())
}

fn merge_ranges(sheet: &Sheet) -> impl Iterator<Item = GridRange> + Clone + '_ {
    sheet.merged_cells.iter().map(|m| GridRange {
        start_row: m.start_row,
        start_col: m.start_col,
        end_row: m.end_row,
        end_col: m.end_col,
    })
}

/// Grow a selection to take in every merged cell it touches, as Excel does.
pub fn expand_to_merges(sheet: &Sheet, range: GridRange) -> GridRange {
    range.expanded(merge_ranges(sheet))
}

/// The selection a viewport paints: the same range, grown to whole merged cells.
pub fn expand_viewport_selection(sheet: &Sheet, vp: &GridViewport) -> (GridViewport, GridRange) {
    let raw = GridRange::spanning(
        (vp.sel_anchor_row, vp.sel_anchor_col),
        (vp.sel_focus_row, vp.sel_focus_col),
    );
    let range = expand_to_merges(sheet, raw);
    let mut vp = *vp;
    if range != raw {
        // The border is drawn on the focus cell. Only the top-left corner of a grown
        // selection is sure not to be hidden under a merge.
        (vp.sel_anchor_row, vp.sel_anchor_col) = (range.end_row, range.end_col);
        (vp.sel_focus_row, vp.sel_focus_col) = (range.start_row, range.start_col);
    }
    (vp, range)
}

/// Where the far end of the selection goes on `Shift+Arrow`: one step past whole merged
/// cells when growing, and clear of the outermost ones when shrinking back to the anchor.
pub fn extend_selection(
    sheet: &Sheet,
    layout: &GridLayout,
    anchor: (u32, u32),
    from: (u32, u32),
    direction: GridNavDirection,
) -> (u32, u32) {
    let selected = expand_to_merges(sheet, GridRange::spanning(anchor, from));
    let home = expand_to_merges(sheet, GridRange::spanning(anchor, anchor));
    let vertical = matches!(direction, GridNavDirection::Up | GridNavDirection::Down);
    // First and last line of a range along the direction of travel.
    let lines = |r: &GridRange| {
        if vertical {
            (r.start_row, r.end_row)
        } else {
            (r.start_col, r.end_col)
        }
    };
    let (at, max) = if vertical {
        (from.0, layout.extent_rows().saturating_sub(1))
    } else {
        (from.1, layout.extent_cols().saturating_sub(1))
    };
    let (first, last) = lines(&selected);
    let (home_first, home_last) = lines(&home);
    let inside = || merge_ranges(sheet).filter(|m| m.intersects(&selected));
    let next = match direction {
        GridNavDirection::Down | GridNavDirection::Right if at < home_first => inside()
            .map(|m| lines(&m))
            .filter(|&(start, _)| start == first)
            .map(|(_, end)| end)
            .fold(first, u32::max)
            .saturating_add(1)
            .min(home_first),
        GridNavDirection::Down | GridNavDirection::Right => last.saturating_add(1).min(max),
        GridNavDirection::Up | GridNavDirection::Left if at > home_last => inside()
            .map(|m| lines(&m))
            .filter(|&(_, end)| end == last)
            .map(|(start, _)| start)
            .fold(last, u32::min)
            .saturating_sub(1)
            .max(home_last),
        GridNavDirection::Up | GridNavDirection::Left => first.saturating_sub(1),
    };
    if vertical {
        (next, from.1)
    } else {
        (from.0, next)
    }
}

/// Find the Excel data-region edge over the entire worksheet (`Ctrl+Arrow` / `End+Arrow` /
/// `Ctrl+Shift+Arrow`):
/// - Starting on a populated cell whose next visible neighbor is also populated: jumps to
///   the last populated cell before a blank.
/// - Otherwise: jumps to the next populated cell, or the last visible cell if none exists.
///
/// Hidden rows and columns are skipped. Only the top-left cell of a merge can be populated;
/// the cells it covers count as blank. A landing inside a merge selects its top-left cell.
pub fn find_data_edge(
    sheet: &Sheet,
    layout: &GridLayout,
    from_row: u32,
    from_col: u32,
    direction: GridNavDirection,
) -> (u32, u32) {
    let max_r = layout.extent_rows().saturating_sub(1);
    let max_c = layout.extent_cols().saturating_sub(1);
    let anchor_of = |r: u32, c: u32| {
        layout
            .merged_range_at(r, c)
            .map_or((r, c), |m| (m.start_row, m.start_col))
    };
    let (row, col) = anchor_of(from_row.min(max_r), from_col.min(max_c));
    let vertical = matches!(direction, GridNavDirection::Up | GridNavDirection::Down);
    let forward = matches!(direction, GridNavDirection::Down | GridNavDirection::Right);
    let (start, max) = if vertical { (row, max_r) } else { (col, max_c) };
    let cell_at = |line: u32| if vertical { (line, col) } else { (row, line) };
    let hidden = |line: u32| {
        if vertical {
            sheet.is_row_hidden(line)
        } else {
            sheet.is_col_hidden(line)
        }
    };
    let step = |line: u32| {
        if forward {
            (line < max).then(|| line + 1)
        } else {
            line.checked_sub(1)
        }
    };
    let next_visible = |line: u32| {
        let mut next = step(line);
        while let Some(line) = next.filter(|&line| hidden(line)) {
            next = step(line);
        }
        next
    };
    let populated = |line: u32| {
        let (r, c) = cell_at(line);
        anchor_of(r, c) == (r, c) && cell_is_populated(sheet, r, c)
    };

    let Some(neighbor) = next_visible(start) else {
        return (row, col);
    };
    let line = if populated(start) && populated(neighbor) {
        let mut line = neighbor;
        while let Some(next) = next_visible(line).filter(|&next| populated(next)) {
            line = next;
        }
        line
    } else {
        // Walk stored cells only: the sheet can be a million rows of nothing.
        let wanted = |&(r, c): &(u32, u32)| {
            let (on_line, line) = if vertical {
                (c == col, r)
            } else {
                (r == row, c)
            };
            let ahead = if forward {
                line > start && line <= max
            } else {
                line < start
            };
            (on_line && ahead && !hidden(line) && populated(line)).then_some(line)
        };
        let cells = &sheet.cells;
        let found = match direction {
            GridNavDirection::Right => cells
                .range((row, col)..=(row, max_c))
                .find_map(|(at, _)| wanted(at)),
            GridNavDirection::Left => cells
                .range((row, 0)..=(row, col))
                .rev()
                .find_map(|(at, _)| wanted(at)),
            GridNavDirection::Down => cells.range((row, 0)..).find_map(|(at, _)| wanted(at)),
            GridNavDirection::Up => cells
                .range(..=(row, col))
                .rev()
                .find_map(|(at, _)| wanted(at)),
        };
        found.unwrap_or_else(|| {
            // The last visible line before the sheet edge. `neighbor` is visible.
            let mut line = if forward { max } else { 0 };
            while line != neighbor && hidden(line) {
                line = if forward { line - 1 } else { line + 1 };
            }
            line
        })
    };
    let (r, c) = cell_at(line);
    anchor_of(r, c)
}

fn make_cell_summary(
    edit: &EditSession,
    sheet_id: SheetId,
    sheet_idx: usize,
    row: u32,
    col: u32,
    merge: Option<CellSpan>,
    cache_only: bool,
) -> CellSummary {
    let wb = edit.workbook();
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
        state: cell_value_state(edit, sheet_idx, row, col, cache_only),
        rtl,
        merge,
    }
}
