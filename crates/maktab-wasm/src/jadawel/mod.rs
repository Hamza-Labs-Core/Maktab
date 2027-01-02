//! Jadawel spreadsheet engine session for the dedicated `jadawel` WASM worker.
//!
//! Delegates spreadsheet parsing, editing, recalculation, layout and rendering to
//! upstream `jadawel-core` and `jadawel-render` with zero bundled fonts and an
//! injected browser clock (`performance.now()` + local JS `Date` calendar date).
//!
//! Loading is strictly cache-first (zero formula evaluation on open). Truncated
//! workbooks and protected sheets enforce read-only boundaries. Delimited export
//! (`write_delimited`) is gated behind explicit single-sheet conversion with formula
//! injection neutralization.

pub mod clock;
pub mod grid;
mod pivot;

use crate::dispatch::EngineSession;
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use clock::{emit_clock_invalid, to_core_date, EditClock, WorkerCalcClock};
use grid::{
    all_sheet_summaries, build_layout, cell_detail_at, expand_to_merges, expand_viewport_selection,
    extend_selection, find_data_edge, hit_test_grid, project_grid_patch, recalc_status,
    to_core_viewport, SheetIdMap, MAX_FILL_CELLS,
};
use jadawel_core::clock::{CalcClock, CivilDate as CoreCivilDate};
use jadawel_core::edit::{
    CellInput, EditSession, FillDirection, INPUT_SPILL_MESSAGE, MERGE_SIZE_MESSAGE,
    MOVE_HEADER_MESSAGE, MOVE_RESULTS_MESSAGE, PASTE_MERGE_MESSAGE, RESULTS_UNCLEAR_MESSAGE,
};
use jadawel_core::error::JadawelError;
use jadawel_core::formula::{EvalLimits, RecalcReport};
use jadawel_core::layout::GridLayout;
use jadawel_core::model::{
    CellValue, Color, MergedRange, Workbook, MAX_CELL_TEXT_CHARS, MAX_EXCEL_COLS, MAX_EXCEL_ROWS,
};
use jadawel_core::parser::parse_bytes;
use jadawel_core::security::SecurityLimits;
use jadawel_core::table::MAX_COLUMN_NAME;
use jadawel_core::write::{write_delimited, write_xlsx, CsvExportOptions};
use jadawel_core::TableCreateOptions;
use jadawel_render::{FontRegistry, NososShaper, PictureLimits, RenderTheme, Renderer};
use maktab_protocol::web::frame::{
    Command, Meta, Op, Point, Viewport, Window, MAX_COMMAND_TEXT_BYTES,
};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_PATCH_NODES,
};
use maktab_protocol::web::sheet::{
    paste_cells, paste_range, CellDetail, CellRef, ColId, DeadlineOutcome, GridEdge, GridEdit,
    GridFillDirection, GridHit, GridNavDirection, GridPatch, GridRange, GridViewport, RowId,
    SheetCacheState, SheetExportMode, SheetId, SheetRange, WorkbookSummary,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use std::sync::Arc;

/// Browser worker security limits aligned with `WebEngine::Jadawel` ceilings.
pub fn web_jadawel_limits() -> SecurityLimits {
    SecurityLimits {
        max_input_bytes: WebEngine::Jadawel.max_file_bytes(),
        ..SecurityLimits::default()
    }
}

/// What pictures may take in the worker. A larger one is drawn as a frame, and a save keeps it.
pub const WEB_PICTURE_LIMITS: PictureLimits = PictureLimits {
    max_pixels: 16_000_000,
    max_read_bytes: 64 * 1024 * 1024,
    max_kept_bytes: 64 * 1024 * 1024,
};

/// Format hint passed to `parse_bytes` (never the real user filename).
fn format_hint(format: LocalFormat) -> &'static str {
    match format {
        LocalFormat::Xlsx => "workbook.xlsx",
        LocalFormat::Ods => "workbook.ods",
        LocalFormat::Csv => "sheet.csv",
        LocalFormat::Tsv => "sheet.tsv",
        _ => "workbook.xlsx",
    }
}

fn direction_str(rtl: bool) -> &'static str {
    if rtl {
        "rtl"
    } else {
        "ltr"
    }
}

/// Map `JadawelError` to a typed protocol error code without exposing raw engine messages.
fn map_jadawel_error(err: &JadawelError) -> WebErrorCode {
    match err {
        JadawelError::InvalidClock(clock_err) => {
            emit_clock_invalid(*clock_err);
            WebErrorCode::Conflict
        }
        JadawelError::SecurityLimit(_) => WebErrorCode::Limit,
        JadawelError::UnsupportedFormat => WebErrorCode::Unsupported,
        JadawelError::MalformedContent(why) => match why.as_str() {
            MERGE_SIZE_MESSAGE | PASTE_MERGE_MESSAGE => WebErrorCode::MergeSize,
            INPUT_SPILL_MESSAGE => WebErrorCode::InputSpill,
            MOVE_HEADER_MESSAGE => WebErrorCode::MoveHeader,
            MOVE_RESULTS_MESSAGE => WebErrorCode::MoveResults,
            RESULTS_UNCLEAR_MESSAGE => WebErrorCode::ResultsUnclear,
            CHANGED_HEADER => WebErrorCode::TableHeader,
            _ => WebErrorCode::Unsupported,
        },
        JadawelError::MalformedArchive(_) | JadawelError::MalformedXml { .. } => {
            WebErrorCode::Unsupported
        }
        JadawelError::FormulaParse(_) | JadawelError::FormulaEval(_) => WebErrorCode::Conflict,
        JadawelError::Io(_) => WebErrorCode::Unsupported,
    }
}

/// Register every verified font pack face into `jadawel_render`'s runtime `FontRegistry`
/// so Arabic + Latin cells shape exclusively from external packs.
fn register_fonts(fonts: &FontStore) {
    let registry = FontRegistry::default();
    for face in fonts.engine_faces() {
        let _ = registry.register(
            face.family.name(),
            face.weight,
            face.italic,
            face.data,
            face.index,
        );
    }
}

/// Deterministic canonical state fingerprint covering workbook structure, formulas,
/// cached/evaluated values, column widths, row heights, and recalculation outcome.
/// Local only, never logged.
pub fn workbook_fingerprint(
    format: LocalFormat,
    wb: &Workbook,
    recalc: &RecalcReport,
    cache_only: bool,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(512);
    buf.extend_from_slice(b"jadawel-state-v2");
    buf.extend_from_slice(format.as_str().as_bytes());
    buf.push(u8::from(wb.date_1904));
    buf.push(u8::from(cache_only));
    buf.push(u8::from(recalc.timed_out));
    buf.extend_from_slice(&(recalc.unsupported_cells as u64).to_le_bytes());
    buf.extend_from_slice(&(recalc.circular_cells as u64).to_le_bytes());
    buf.extend_from_slice(&(wb.sheets.len() as u64).to_le_bytes());
    for sheet in &wb.sheets {
        buf.extend_from_slice(&(sheet.name.len() as u64).to_le_bytes());
        buf.extend_from_slice(sheet.name.as_bytes());
        buf.push(u8::from(sheet.right_to_left));
        buf.push(u8::from(sheet.protected));
        buf.push(u8::from(sheet.truncated));
        buf.extend_from_slice(&sheet.freeze_panes.frozen_rows.to_le_bytes());
        buf.extend_from_slice(&sheet.freeze_panes.frozen_cols.to_le_bytes());
        // An edit can make room for its text. The fonts decide how much.
        let mut size = |at: u32, px: Option<f32>, fitted: bool| {
            buf.extend_from_slice(&at.to_le_bytes());
            buf.extend_from_slice(&px.map_or(u32::MAX, f32::to_bits).to_le_bytes());
            buf.push(u8::from(fitted));
        };
        size(sheet.columns.len() as u32, None, false);
        for (&col, spec) in &sheet.columns {
            size(col, spec.width_px, spec.fitted);
        }
        size(sheet.rows.len() as u32, None, false);
        for (&row, spec) in &sheet.rows {
            size(row, spec.height_px, spec.fitted);
        }
        // A headerless table can change no cells at all. Include every table
        // without a retained XLSX part, including tables imported from ODS.
        for table in sheet.tables.iter().filter(|t| t.raw_part.is_none()) {
            let r = table.range;
            buf.extend_from_slice(b"table");
            for n in [table.id, r.start_row, r.start_col, r.end_row, r.end_col] {
                buf.extend_from_slice(&n.to_le_bytes());
            }
            buf.push(u8::from(table.header_row));
            buf.extend_from_slice(&(table.name.len() as u64).to_le_bytes());
            buf.extend_from_slice(table.name.as_bytes());
        }
        buf.extend_from_slice(&(sheet.cells.len() as u64).to_le_bytes());
        for (&(r, c), cell) in &sheet.cells {
            buf.extend_from_slice(&r.to_le_bytes());
            buf.extend_from_slice(&c.to_le_bytes());
            match &cell.formula {
                Some(f) => {
                    buf.push(1);
                    buf.extend_from_slice(&(f.len() as u64).to_le_bytes());
                    buf.extend_from_slice(f.as_bytes());
                }
                None => buf.push(0),
            }
            match &cell.value {
                CellValue::Empty => buf.push(0),
                CellValue::Number(n) => {
                    buf.push(1);
                    // Canonicalize -0.0 to +0.0 for deterministic fingerprints.
                    let norm = if *n == 0.0 { 0.0 } else { *n };
                    buf.extend_from_slice(&norm.to_bits().to_le_bytes());
                }
                CellValue::Text(s) => {
                    buf.push(2);
                    buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
                    buf.extend_from_slice(s.as_bytes());
                }
                CellValue::RichText(runs) => {
                    buf.push(3);
                    buf.extend_from_slice(&(runs.len() as u64).to_le_bytes());
                    for run in runs.iter() {
                        buf.extend_from_slice(&(run.text.len() as u64).to_le_bytes());
                        buf.extend_from_slice(run.text.as_bytes());
                    }
                }
                CellValue::Bool(b) => {
                    buf.push(4);
                    buf.push(u8::from(*b));
                }
                CellValue::Error(e) => {
                    buf.push(5);
                    buf.extend_from_slice(e.as_str().as_bytes());
                }
            }
        }
    }
    sha256(&buf)
}

/// Stateful Jadawel spreadsheet session inside the dedicated `jadawel` WASM worker.
pub struct JadawelSession {
    original_format: LocalFormat,
    original_bytes: Vec<u8>,
    edit: Option<EditSession>,
    editable: bool,
    cache_only: bool,
    /// The opened file has formulas. Without any there are no saved results to speak of.
    has_formulas: bool,
    sheet_ids: SheetIdMap,
    active_sheet: SheetId,
    active_viewport: GridViewport,
    layout_cache: Option<(usize, u64, GridLayout)>,
    fingerprint_cache: Option<(u64, bool, [u8; 32])>,
    renderer: Renderer,
    /// Measures what is typed, so that columns and rows make room for it as on the desktop.
    measurer: Arc<NososShaper>,
    last_font_epoch: u32,
    security_limits: SecurityLimits,
    eval_limits: EvalLimits,
    calc_clock: Arc<EditClock>,
    telemetry_clock: fn() -> u64,
    /// Last journaled civil date observed in this session (reused by legacy `Command::Sheet`).
    journaled_date: Option<CoreCivilDate>,
}

fn zero_clock() -> u64 {
    0
}

/// A leading '=' needs a literal prefix when pasted. UTF-8 byte length
/// already bounds UTF-16 units for the common short values.
fn fits_paste_input(raw: &str) -> bool {
    raw.len() < MAX_CELL_TEXT_CHARS
        || raw.encode_utf16().count() + usize::from(raw.starts_with('=')) <= MAX_CELL_TEXT_CHARS
}

// Each generated name starts searching again at Column1. Keep wide tables
// with explicit labels, and bound the quadratic search for unnamed columns.
const MAX_AUTO_NAMED_WIDTH: u32 = 1024;
const CHANGED_HEADER: &str = "Table header changed";

fn check_table_range(
    book: &Workbook,
    index: usize,
    r: GridRange,
    header_row: bool,
) -> Result<(), WebErrorCode> {
    let sheet = &book.sheets[index];
    let intersects = |area: MergedRange| {
        r.intersects(&GridRange::spanning(
            (area.start_row, area.start_col),
            (area.end_row, area.end_col),
        ))
    };
    // Followers can be empty or absent. Check every anchor, even outside the
    // selection. The engine would otherwise allow a table to displace a spill.
    for (&(row, col), cell) in sheet.cells.busy() {
        if let Some(area) = cell.array_range {
            // A malformed extent may start away from the actual formula.
            if intersects(area)
                || r.intersects(&GridRange::spanning(
                    (row, col),
                    (area.end_row, area.end_col),
                ))
            {
                return Err(WebErrorCode::InputSpill);
            }
        } else if cell.spill.is_some() && r.intersects(&GridRange::spanning((row, col), (row, col)))
        {
            return Err(WebErrorCode::InputSpill);
        }
    }
    if (header_row && r.start_row == r.end_row)
        || sheet
            .auto_filter
            .as_ref()
            .is_some_and(|filter| intersects(filter.range))
    {
        return Err(WebErrorCode::Unsupported);
    }
    let rows = r.start_row..=r.end_row;
    if sheet
        .hidden_row_ranges
        .iter()
        .any(|&(start, end)| start <= r.end_row && end >= r.start_row)
        || sheet.rows.range(rows.clone()).any(|(_, row)| row.hidden)
        || sheet.filter_hidden_rows.range(rows).next().is_some()
        || (r.start_col..=r.end_col).any(|col| sheet.is_col_hidden(col))
    {
        return Err(WebErrorCode::TableHidden);
    }
    let width = r.end_col - r.start_col + 1;
    if width as usize > jadawel_core::edit::MAX_TABLE_COLUMNS
        || (!header_row && width > MAX_AUTO_NAMED_WIDTH)
    {
        return Err(WebErrorCode::Limit);
    }
    if !header_row {
        return Ok(());
    }
    // The engine rebuilds header cells from their formatted text and style.
    // Check the stored data first, before asking it to generate any names.
    let mut names = std::collections::HashSet::new();
    for col in r.start_col..=r.end_col {
        let cell = sheet.get_cell(r.start_row, col);
        if let Some(cell) = cell {
            if cell.formula.is_some() || cell.hyperlink.is_some() || cell.picture.is_some() {
                return Err(WebErrorCode::TableHeader);
            }
            if let CellValue::Text(text) = &cell.value {
                if text.trim().is_empty()
                    || text.encode_utf16().count() > MAX_COLUMN_NAME
                    || book.format_cell_value(&cell.value, cell.style_id) != text.as_ref()
                    || !names.insert(text.to_lowercase())
                {
                    return Err(WebErrorCode::TableHeader);
                }
                continue;
            }
            if !cell.value.is_empty() {
                return Err(WebErrorCode::TableHeader);
            }
        }
        if width > MAX_AUTO_NAMED_WIDTH {
            return Err(WebErrorCode::Limit);
        }
    }
    Ok(())
}

impl Default for JadawelSession {
    fn default() -> Self {
        Self::new()
    }
}

impl JadawelSession {
    pub fn new() -> Self {
        Self::with_clock(Arc::new(WorkerCalcClock))
    }

    /// Construct a session with an injected [`CalcClock`] (for deterministic clock tests).
    pub fn with_clock(calc_clock: Arc<dyn CalcClock>) -> Self {
        Self {
            original_format: LocalFormat::Xlsx,
            original_bytes: Vec::new(),
            edit: None,
            editable: false,
            cache_only: true,
            has_formulas: false,
            sheet_ids: SheetIdMap::default(),
            active_sheet: SheetId(1),
            active_viewport: GridViewport {
                sheet: SheetId(1),
                scroll_x: 0,
                scroll_y: 0,
                width_px: 800,
                height_px: 480,
                zoom_q: Viewport::UNIT_SCALE,
                active_row: RowId(0),
                active_col: ColId(0),
                sel_anchor_row: 0,
                sel_anchor_col: 0,
                sel_focus_row: 0,
                sel_focus_col: 0,
                dark: false,
                arabic: false,
                nav_epoch: 1,
                nav_seq: 0,
            },
            layout_cache: None,
            fingerprint_cache: None,
            renderer: Renderer::new().with_picture_limits(WEB_PICTURE_LIMITS),
            measurer: Arc::new(NososShaper::new()),
            last_font_epoch: 0,
            security_limits: web_jadawel_limits(),
            eval_limits: EvalLimits::default(),
            calc_clock: EditClock::new(calc_clock),
            telemetry_clock: zero_clock,
            journaled_date: None,
        }
    }

    /// Override formula evaluation budgets (defaults match engine defaults: 500k steps,
    /// depth 64, 2s deadline, 200k range elements).
    pub fn set_eval_limits(&mut self, limits: EvalLimits) {
        self.eval_limits = limits.clone();
        if let Some(edit) = self.edit.as_mut() {
            edit.set_eval_limits(limits);
        }
    }

    /// Override parser security limits (for bounded security/truncation tests).
    pub fn set_security_limits(&mut self, limits: SecurityLimits) {
        self.security_limits = limits;
    }

    /// Replace the injected calculation clock on an open or unopened session.
    pub fn set_calc_clock(&mut self, calc_clock: Arc<dyn CalcClock>) {
        self.calc_clock = EditClock::new(calc_clock);
        if let Some(edit) = self.edit.as_mut() {
            edit.set_clock(self.calc_clock.clone());
        }
    }

    fn elapsed_bucket(&self, started: u64) -> &'static str {
        duration_bucket((self.telemetry_clock)().saturating_sub(started))
    }

    fn session(&self) -> Result<&EditSession, WebErrorCode> {
        self.edit.as_ref().ok_or(WebErrorCode::Conflict)
    }

    fn session_mut(&mut self) -> Result<&mut EditSession, WebErrorCode> {
        self.edit.as_mut().ok_or(WebErrorCode::Conflict)
    }

    /// Before anything is measured or drawn. After a crash the edits are done again before
    /// the first picture, and have to give the same widths.
    fn give_fonts(&mut self, fonts: &FontStore) {
        if fonts.epoch() != self.last_font_epoch {
            register_fonts(fonts);
            self.renderer.shaper().clear_cache();
            self.measurer.clear_cache();
            self.last_font_epoch = fonts.epoch();
        }
    }

    fn fingerprint(&self) -> Result<[u8; 32], WebErrorCode> {
        let sess = self.session()?;
        Ok(workbook_fingerprint(
            self.original_format,
            sess.workbook(),
            sess.recalc_report(),
            self.cache_only,
        ))
    }

    /// Whether what the sheet shows are results saved in the file, not calculated here.
    fn shows_cached(&self) -> bool {
        self.cache_only && self.has_formulas
    }

    fn cached_fingerprint(&mut self) -> Result<[u8; 32], WebErrorCode> {
        let rev = self.session()?.revision();
        if let Some((cached_rev, cached_only, fp)) = self.fingerprint_cache {
            if cached_rev == rev && cached_only == self.cache_only {
                return Ok(fp);
            }
        }
        let fp = self.fingerprint()?;
        self.fingerprint_cache = Some((rev, self.cache_only, fp));
        Ok(fp)
    }

    fn layout_for(&mut self, sheet_idx: usize) -> Result<GridLayout, WebErrorCode> {
        let rev = self.session()?.revision();
        if let Some((cached_idx, cached_rev, ref layout)) = self.layout_cache {
            if cached_idx == sheet_idx && cached_rev == rev {
                return Ok(layout.clone());
            }
        }
        let sheet = self
            .session()?
            .workbook()
            .sheets
            .get(sheet_idx)
            .ok_or(WebErrorCode::Conflict)?;
        let mut layout = build_layout(sheet, self.editable);
        // Conditional formatting, and the mark on results that may be out of date.
        let session = self.session_mut()?;
        layout.set_rules(session.rules(sheet_idx));
        layout.set_old_results(sheet_idx, &session.recalc_report().old_results);
        self.layout_cache = Some((sheet_idx, rev, layout.clone()));
        Ok(layout)
    }

    fn emit_recalc_event(&self, report: &RecalcReport, started: u64) {
        let cache_state = if report.incomplete() {
            SheetCacheState::Incomplete
        } else {
            SheetCacheState::Fresh
        };
        let deadline_outcome = if report.timed_out {
            if report.steps_used >= self.eval_limits.max_steps {
                DeadlineOutcome::StepLimit
            } else {
                DeadlineOutcome::TimedOut
            }
        } else {
            DeadlineOutcome::Ok
        };
        tracing::info!(
            name: "formula.recalc",
            engine = "jadawel",
            evaluated_cells = report.evaluated_cells as u64,
            circular_cells = report.circular_cells as u64,
            unsupported_cells = report.unsupported_cells as u64,
            steps_used = report.steps_used as u64,
            cache_state = cache_state.as_str(),
            deadline_outcome = deadline_outcome.as_str(),
            duration_bucket = self.elapsed_bucket(started),
            outcome = "ok",
            "workbook recalculated"
        );
    }

    fn apply_set_input(
        &mut self,
        sheet_idx: usize,
        row: u32,
        col: u32,
        raw: &str,
        date: CoreCivilDate,
    ) -> Result<RecalcReport, WebErrorCode> {
        if !self.editable {
            return Err(WebErrorCode::Permission);
        }
        let started = (self.telemetry_clock)();
        let sess = self.session_mut()?;
        let Some(sheet) = sess.workbook().sheets.get(sheet_idx) else {
            return Err(WebErrorCode::Permission);
        };
        if sheet.protected {
            return Err(WebErrorCode::Permission);
        }
        // Typing or setting input on a merged cell ALWAYS targets its anchor, never a hidden cell.
        let (target_row, target_col) = sheet
            .merged_cells
            .iter()
            .find(|m| m.contains(row, col))
            .map_or((row, col), |m| (m.start_row, m.start_col));
        let report = sess
            .set_cell_input_on(sheet_idx, target_row, target_col, raw, date)
            .map_err(|e| map_jadawel_error(&e))?;
        self.cache_only = false;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.emit_recalc_event(&report, started);
        Ok(report)
    }

    fn apply_paste(
        &mut self,
        at: CellRef,
        text: &str,
        date: CoreCivilDate,
    ) -> Result<RecalcReport, WebErrorCode> {
        paste_range(at, text)?;
        let (index, top, left) = self.sheet_ids.resolve_cell(at)?;
        let sheet = self
            .session()?
            .workbook()
            .sheets
            .get(index)
            .ok_or(WebErrorCode::Conflict)?;
        if !self.editable || sheet.protected {
            return Err(WebErrorCode::Permission);
        }
        if !sheet.merged_cells.is_empty() && self.layout_for(index)?.merges_truncated() {
            return Err(WebErrorCode::Limit);
        }

        // Keep the decoded text alive for the borrowed inputs. Use physical
        // coordinates even for filtered rows, and leave missing ragged fields alone.
        let values: Vec<_> = paste_cells(text)
            .map(|cell| {
                let mut raw = cell.value();
                if raw.starts_with('=') {
                    raw.insert(0, '\'');
                }
                (top + cell.row, left + cell.col, raw)
            })
            .collect();
        let inputs: Vec<_> = values
            .iter()
            .map(|(row, col, raw)| CellInput {
                row: *row,
                col: *col,
                raw,
            })
            .collect();
        // The engine validates the whole batch (including UTF-16 lengths and
        // merged followers), calculates once and reserves both history directions
        // against the real stacks. An outer compound step would hide that history.
        let started = (self.telemetry_clock)();
        let report = self
            .session_mut()?
            .set_cell_inputs_on(index, &inputs, date)
            .map_err(|e| map_jadawel_error(&e))?;
        self.journaled_date = Some(date);
        self.cache_only = false;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.emit_recalc_event(&report, started);
        Ok(report)
    }

    fn apply_move(
        &mut self,
        source: SheetRange,
        at: CellRef,
        before: &[u8; 32],
        date: CoreCivilDate,
    ) -> Result<RecalcReport, WebErrorCode> {
        let dest = source.destination(at).ok_or(WebErrorCode::Limit)?;
        if source == dest || self.cached_fingerprint()? != *before {
            return Err(WebErrorCode::Conflict);
        }
        // Recheck the source at commit and replay, even for a directly supplied op.
        self.sheet_clipboard(source, true)?;
        let from = self
            .sheet_ids
            .index_of(source.sheet)
            .ok_or(WebErrorCode::Conflict)?;
        let (to, row, col) = self.sheet_ids.resolve_cell(at)?;
        let sheet = &self.session()?.workbook().sheets[to];
        let target = dest.range;
        if sheet.truncated {
            return Err(WebErrorCode::Limit);
        }
        if sheet.protected
            || (row..=target.end_row).any(|r| sheet.filtered_out(r) || sheet.is_row_hidden(r))
            || (col..=target.end_col).any(|c| sheet.is_col_hidden(c))
        {
            return Err(WebErrorCode::Permission);
        }
        let r = source.range;
        let area = MergedRange::clamped(r.start_row, r.start_col, r.end_row, r.end_col);
        self.checked_step(date, &|edit| {
            edit.set_civil_date(Some(date));
            let result = edit.move_range(from, area, to, (row, col));
            edit.set_civil_date(None);
            if result.is_err() {
                // A range too large for undo can be staged by the engine.
                // Never retain or accept the destructive fallback.
                edit.confirm_range_edit(false)?;
            }
            result.map(|_| ())
        })
    }

    fn apply_table(
        &mut self,
        source: SheetRange,
        header_row: bool,
        before: &[u8; 32],
        date: CoreCivilDate,
    ) -> Result<RecalcReport, WebErrorCode> {
        if !source.is_valid() {
            return Err(WebErrorCode::Limit);
        }
        let index = self
            .sheet_ids
            .index_of(source.sheet)
            .ok_or(WebErrorCode::Conflict)?;
        if self.cached_fingerprint()? != *before {
            return Err(WebErrorCode::Conflict);
        }
        let book = self.session()?.snapshot();
        let sheet = &book.sheets[index];
        if !self.editable || sheet.protected || sheet.truncated {
            return Err(WebErrorCode::Permission);
        }
        let r = source.range;
        check_table_range(&book, index, r, header_row)?;
        self.checked_step(date, &|edit| {
            edit.set_civil_date(Some(date));
            let result = edit.create_table(
                index,
                r.start_row,
                r.start_col,
                r.end_row,
                r.end_col,
                TableCreateOptions {
                    header_row,
                    ..Default::default()
                },
            );
            edit.set_civil_date(None);
            result?;
            // A generated name can collide with a later label. Refuse inside
            // the transaction if the engine rewrote any existing header.
            if header_row {
                let after = &edit.workbook().sheets[index];
                for col in r.start_col..=r.end_col {
                    let old = sheet.get_cell(r.start_row, col);
                    if old.is_some_and(|c| !c.value.is_empty())
                        && old != after.get_cell(r.start_row, col)
                    {
                        return Err(JadawelError::MalformedContent(CHANGED_HEADER.into()));
                    }
                }
            }
            Ok(())
        })
    }

    fn checked_step(
        &mut self,
        date: CoreCivilDate,
        run: &dyn Fn(&mut EditSession) -> Result<(), JadawelError>,
    ) -> Result<RecalcReport, WebErrorCode> {
        let started = (self.telemetry_clock)();
        let session = self.session_mut()?;
        // The outer step restores the book, report, revision and history on Err.
        // Private stacks only check whether this step fits by itself. Earlier
        // history can still cause the engine to evict redo on a later undo.
        session
            .as_one_step(|trial| {
                trial.as_one_step(run)?;
                if !trial.undo() || !trial.redo() || !trial.can_undo() {
                    return Err(JadawelError::SecurityLimit("edit history".into()));
                }
                Ok(())
            })
            .map_err(|e| map_jadawel_error(&e))?;
        let report = session.recalc_report().clone();
        self.journaled_date = Some(date);
        self.cache_only = false;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.emit_recalc_event(&report, started);
        Ok(report)
    }

    /// The range a clear acts on. The selection sent by the shell can end inside a merged
    /// cell that is off screen, so it is grown here.
    fn whole_merges(&self, sheet_idx: usize, range: GridRange) -> Result<GridRange, WebErrorCode> {
        let workbook = self.session()?.workbook();
        let sheet = workbook
            .sheets
            .get(sheet_idx)
            .ok_or(WebErrorCode::Conflict)?;
        Ok(expand_to_merges(sheet, range))
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fill_range(
        &mut self,
        sheet_idx: usize,
        start_row: u32,
        start_col: u32,
        end_row: u32,
        end_col: u32,
        direction: GridFillDirection,
        date: CoreCivilDate,
    ) -> Result<RecalcReport, WebErrorCode> {
        if !self.editable {
            return Err(WebErrorCode::Permission);
        }
        // Not grown to whole merges: a fill can undo merges, so a range that ends inside one
        // is refused. The shell sends the whole-merge selection it was given.
        let range = GridRange::spanning((start_row, start_col), (end_row, end_col));
        let (r_lo, r_hi) = (range.start_row, range.end_row);
        let (c_lo, c_hi) = (range.start_col, range.end_col);
        if r_hi >= MAX_EXCEL_ROWS || c_hi >= MAX_EXCEL_COLS {
            return Err(WebErrorCode::Conflict);
        }
        let area = (u64::from(r_hi - r_lo) + 1).saturating_mul(u64::from(c_hi - c_lo) + 1);
        if area == 0 || area > MAX_FILL_CELLS as u64 {
            return Err(WebErrorCode::Limit);
        }
        {
            let sess = self.session()?;
            let sh = sess
                .workbook()
                .sheets
                .get(sheet_idx)
                .ok_or(WebErrorCode::Conflict)?;
            if sh.protected {
                return Err(WebErrorCode::Permission);
            }
        }
        let core_dir = match direction {
            GridFillDirection::Down => FillDirection::Down,
            GridFillDirection::Right => FillDirection::Right,
        };
        let started = (self.telemetry_clock)();
        let before = self.session()?.revision();
        let report = self
            .session_mut()?
            .fill_range_on(sheet_idx, r_lo, c_lo, r_hi, c_hi, core_dir, date)
            .map_err(|e| map_jadawel_error(&e))?;
        self.journaled_date = Some(date);
        if self.session()?.revision() == before {
            // Nothing to fill, such as one merged cell. Nothing was recalculated either.
            return Ok(report);
        }
        self.cache_only = false;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.emit_recalc_event(&report, started);
        Ok(report)
    }
}

impl EngineSession for JadawelSession {
    fn set_clock(&mut self, clock: fn() -> u64) {
        self.telemetry_clock = clock;
    }

    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        if format.engine() != WebEngine::Jadawel {
            return Err(WebErrorCode::Unsupported);
        }
        let started = (self.telemetry_clock)();
        let wb = parse_bytes(bytes, Some(format_hint(format)), &self.security_limits)
            .map_err(|e| map_jadawel_error(&e))?;
        let sheet_count = wb.sheets.len();
        let cell_count: usize = wb.sheets.iter().map(|s| s.cells.len()).sum();
        let rtl = wb.sheets.first().is_some_and(|s| s.right_to_left);
        let has_formulas = wb
            .sheets
            .iter()
            .any(|sheet| sheet.cells.values().any(|cell| cell.formula.is_some()));

        let mut sess = EditSession::from_workbook(wb);
        sess.set_text_measurer(self.measurer.clone());
        sess.set_clock(self.calc_clock.clone());
        sess.set_eval_limits(self.eval_limits.clone());
        // Cache-first open: NEVER evaluate formulas automatically on open.
        let editable = sess.ensure_editable().is_ok();
        let sheet_ids = SheetIdMap::from_sheet_count(sheet_count);
        let active_sheet = sheet_ids.first_id();
        let fp = workbook_fingerprint(format, sess.workbook(), sess.recalc_report(), true);

        self.original_format = format;
        self.original_bytes = bytes.to_vec();
        self.edit = Some(sess);
        self.editable = editable;
        self.cache_only = true;
        self.has_formulas = has_formulas;
        self.sheet_ids = sheet_ids;
        self.active_sheet = active_sheet;
        self.active_viewport.sheet = active_sheet;
        self.active_viewport.scroll_x = 0;
        self.active_viewport.scroll_y = 0;
        self.active_viewport.active_row = RowId(0);
        self.active_viewport.active_col = ColId(0);
        self.active_viewport.sel_anchor_row = 0;
        self.active_viewport.sel_anchor_col = 0;
        self.active_viewport.sel_focus_row = 0;
        self.active_viewport.sel_focus_col = 0;
        self.active_viewport.nav_seq = 0;
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.journaled_date = None;

        tracing::info!(
            name: "grid.open",
            engine = "jadawel",
            sheet_count = sheet_count as u64,
            cell_count = cell_count as u64,
            cache_state = SheetCacheState::CacheOnly.as_str(),
            direction = direction_str(rtl),
            duration_bucket = self.elapsed_bucket(started),
            outcome = "ok",
            "workbook opened cache-first"
        );

        Ok(Meta {
            format,
            blocks: sheet_count.min(u32::MAX as usize) as u32,
            editable,
            rtl,
            across: [0; 4],
            fingerprint: fp,
        })
    }

    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        if !matches!(
            format,
            LocalFormat::Xlsx | LocalFormat::Ods | LocalFormat::Csv | LocalFormat::Tsv
        ) {
            return Err(WebErrorCode::Unsupported);
        }
        let mut meta = self.create(rtl)?;
        self.original_format = format;
        meta.format = format;
        Ok(meta)
    }

    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode> {
        let started = (self.telemetry_clock)();
        let mut sess = EditSession::new_blank(rtl);
        sess.set_text_measurer(self.measurer.clone());
        sess.set_clock(self.calc_clock.clone());
        sess.set_eval_limits(self.eval_limits.clone());
        let sheet_ids = SheetIdMap::from_sheet_count(sess.workbook().sheets.len());
        let active_sheet = sheet_ids.first_id();
        let fp = workbook_fingerprint(
            LocalFormat::Xlsx,
            sess.workbook(),
            sess.recalc_report(),
            false,
        );

        self.original_format = LocalFormat::Xlsx;
        self.original_bytes.clear();
        self.edit = Some(sess);
        self.editable = true;
        self.cache_only = false;
        self.sheet_ids = sheet_ids;
        self.active_sheet = active_sheet;
        self.active_viewport.sheet = active_sheet;
        self.active_viewport.scroll_x = 0;
        self.active_viewport.scroll_y = 0;
        self.active_viewport.active_row = RowId(0);
        self.active_viewport.active_col = ColId(0);
        self.layout_cache = None;
        self.fingerprint_cache = None;

        tracing::info!(
            name: "grid.open",
            engine = "jadawel",
            sheet_count = 1u64,
            cell_count = 0u64,
            cache_state = SheetCacheState::Fresh.as_str(),
            direction = direction_str(rtl),
            duration_bucket = self.elapsed_bucket(started),
            outcome = "ok",
            "blank workbook created"
        );

        Ok(Meta {
            format: LocalFormat::Xlsx,
            blocks: 1,
            editable: true,
            rtl,
            across: [0; 4],
            fingerprint: fp,
        })
    }

    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        self.give_fonts(fonts);
        self.calc_clock.begin(&op.id);
        let (focus_node, patch_status) = match &op.command {
            Command::Sheet(edit) => {
                let sheet_idx = edit.sheet as usize;
                let date = match self.journaled_date {
                    Some(d) => d,
                    None => {
                        let sampled = self.calc_clock.local_date().map_err(|err| {
                            emit_clock_invalid(err);
                            WebErrorCode::Conflict
                        })?;
                        self.journaled_date = Some(sampled);
                        sampled
                    }
                };
                let report =
                    self.apply_set_input(sheet_idx, edit.row, edit.col, &edit.input, date)?;
                let sess = self.session()?;
                let display = sess
                    .workbook()
                    .sheets
                    .get(sheet_idx)
                    .map(|sh| sh.formatted_cell_text(edit.row, edit.col, sess.workbook()))
                    .unwrap_or_default();
                let rtl = sess
                    .workbook()
                    .sheets
                    .get(sheet_idx)
                    .is_some_and(|sh| sh.right_to_left);
                let node = Node {
                    id: (u64::from(edit.row) << 32) | u64::from(edit.col),
                    role: Role::Cell,
                    rtl,
                    text: display,
                };
                let status = if report.incomplete() {
                    PatchStatus::Partial
                } else {
                    PatchStatus::Complete
                };
                (Some(node), status)
            }
            Command::Grid(edit) => match edit {
                GridEdit::SetInput { at, raw, date } => {
                    let (sheet_idx, row, col) = self.sheet_ids.resolve_cell(*at)?;
                    let core_date = to_core_date(*date)?;
                    self.journaled_date = Some(core_date);
                    let report = self.apply_set_input(sheet_idx, row, col, raw, core_date)?;
                    let sess = self.session()?;
                    let sh = &sess.workbook().sheets[sheet_idx];
                    let node = Node {
                        id: (u64::from(row) << 32) | u64::from(col),
                        role: Role::Cell,
                        rtl: sh.right_to_left,
                        text: sh.formatted_cell_text(row, col, sess.workbook()),
                    };
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (Some(node), status)
                }
                GridEdit::MoveRange {
                    source,
                    at,
                    before,
                    date,
                } => {
                    let report = self.apply_move(*source, *at, before, to_core_date(*date)?)?;
                    (
                        None,
                        if report.incomplete() {
                            PatchStatus::Partial
                        } else {
                            PatchStatus::Complete
                        },
                    )
                }
                GridEdit::CreateTable {
                    source,
                    header_row,
                    before,
                    date,
                } => {
                    let report =
                        self.apply_table(*source, *header_row, before, to_core_date(*date)?)?;
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::Paste { at, text, date } => {
                    let report = self.apply_paste(*at, text, to_core_date(*date)?)?;
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::Recalculate { date } => {
                    if !self.editable {
                        return Err(WebErrorCode::Permission);
                    }
                    let core_date = to_core_date(*date)?;
                    self.journaled_date = Some(core_date);
                    let started = (self.telemetry_clock)();
                    let report = self
                        .session_mut()?
                        .recalculate_with_date(Some(core_date))
                        .map_err(|e| map_jadawel_error(&e))?;
                    self.cache_only = false;
                    self.layout_cache = None;
                    self.emit_recalc_event(&report, started);
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::Undo => {
                    if !self.editable {
                        return Err(WebErrorCode::Permission);
                    }
                    let changed = self.session_mut()?.undo();
                    if !changed {
                        return Err(WebErrorCode::Conflict);
                    }
                    self.layout_cache = None;
                    self.fingerprint_cache = None;
                    let status = if self.session()?.recalc_report().incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::Redo { date } => {
                    if !self.editable {
                        return Err(WebErrorCode::Permission);
                    }
                    let changed = self.session_mut()?.redo();
                    if !changed {
                        return Err(WebErrorCode::Conflict);
                    }
                    if let Some(d) = date {
                        let core_date = to_core_date(*d)?;
                        self.journaled_date = Some(core_date);
                        let started = (self.telemetry_clock)();
                        // Recalculate in place without pushing an undo checkpoint so the
                        // remaining redo stack stays intact for consecutive redos.
                        let res = self
                            .session_mut()?
                            .recalculate_in_place_with_date(Some(core_date));
                        let report = match res {
                            Ok(report) => report,
                            Err(e) => {
                                let _ = self.session_mut().map(EditSession::undo);
                                return Err(map_jadawel_error(&e));
                            }
                        };
                        self.cache_only = false;
                        self.emit_recalc_event(&report, started);
                    }
                    self.layout_cache = None;
                    self.fingerprint_cache = None;
                    let status = if self.session()?.recalc_report().incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::ClearRange {
                    sheet,
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                    date,
                } => {
                    if !self.editable {
                        return Err(WebErrorCode::Permission);
                    }
                    let sheet_idx = self
                        .sheet_ids
                        .index_of(*sheet)
                        .ok_or(WebErrorCode::Conflict)?;
                    if self
                        .session()?
                        .workbook()
                        .sheets
                        .get(sheet_idx)
                        .is_none_or(|sh| sh.protected)
                    {
                        return Err(WebErrorCode::Permission);
                    }
                    let core_date = to_core_date(*date)?;
                    let range = self.whole_merges(
                        sheet_idx,
                        GridRange::spanning((start_row.0, start_col.0), (end_row.0, end_col.0)),
                    )?;
                    let started = (self.telemetry_clock)();
                    let sess = self.session_mut()?;
                    sess.set_civil_date(Some(core_date));
                    let res = sess.clear_range(
                        sheet_idx,
                        range.start_row,
                        range.start_col,
                        range.end_row,
                        range.end_col,
                    );
                    sess.set_civil_date(None);
                    let report = res.map_err(|e| map_jadawel_error(&e))?;
                    self.cache_only = false;
                    self.layout_cache = None;
                    self.emit_recalc_event(&report, started);
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
                GridEdit::FillRange {
                    sheet,
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                    direction,
                    date,
                } => {
                    let sheet_idx = self
                        .sheet_ids
                        .index_of(*sheet)
                        .ok_or(WebErrorCode::Conflict)?;
                    let core_date = to_core_date(*date)?;
                    let report = self.apply_fill_range(
                        sheet_idx,
                        start_row.0,
                        start_col.0,
                        end_row.0,
                        end_col.0,
                        *direction,
                        core_date,
                    )?;
                    let status = if report.incomplete() {
                        PatchStatus::Partial
                    } else {
                        PatchStatus::Complete
                    };
                    (None, status)
                }
            },
            Command::Studio(edit) => {
                self.apply_pivot(edit)?;
                let status = if self.session()?.recalc_report().incomplete() {
                    PatchStatus::Partial
                } else {
                    PatchStatus::Complete
                };
                (None, status)
            }
            _ => return Err(WebErrorCode::Unsupported),
        };

        let fp = self.fingerprint()?;
        let focus = focus_node.as_ref().map(|n| n.id);
        let upserts = focus_node.into_iter().collect();
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: fp,
            upserts,
            removed: Vec::new(),
            focus,
            status: patch_status,
        })
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let started = (self.telemetry_clock)();
        let len = checked_len(view.w, view.h, limits.max_surface_px)?;
        self.give_fonts(fonts);
        let sheet_idx = self
            .sheet_ids
            .index_of(self.active_viewport.sheet)
            .unwrap_or(0);
        let layout = self.layout_for(sheet_idx)?;

        // Derive DPR from the wire viewport scale (falling back to backing/CSS ratio if zero)
        // while keeping exact `view.w x view.h` backing-store dimensions.
        let mut core_vp = to_core_viewport(&self.active_viewport);
        let dpr = if view.scale > 0 {
            (view.scale as f32 / Viewport::UNIT_SCALE as f32).clamp(0.5, 3.0)
        } else {
            ((f64::from(view.w) / f64::from(core_vp.width.max(1.0))) as f32).clamp(0.5, 3.0)
        };
        core_vp.width = view.w as f32 / dpr;
        core_vp.height = view.h as f32 / dpr;

        // Match Jadawel's desktop selection without changing workbook styles.
        let dark = self.active_viewport.dark;
        let theme = RenderTheme {
            arabic: self.active_viewport.arabic,
            header_selected_bg: if dark {
                Color::rgb(23, 57, 49)
            } else {
                Color::rgb(214, 246, 235)
            },
            header_selected_ink: if dark {
                Color::rgb(121, 236, 194)
            } else {
                Color::rgb(0, 99, 70)
            },
            accent: Color::rgb(16, 185, 129),
            selection_fill: Color::rgba(16, 185, 129, 31),
            ..if dark {
                RenderTheme::dark()
            } else {
                RenderTheme::light()
            }
        };

        let (dl, pixmap) = {
            let sess = self.session()?;
            let wb = sess.workbook();
            let sheet = wb.sheets.get(sheet_idx).ok_or(WebErrorCode::Conflict)?;
            let dl = layout.build_display_list(wb, sheet, &core_vp, self.renderer.shaper());
            let pixmap = self.renderer.render(&dl, &theme, dpr);
            (dl, pixmap)
        };

        // Blit into an exact `view.w x view.h` premultiplied RGBA8 surface.
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| WebErrorCode::Limit)?;
        data.resize(len, 255);
        let src = pixmap.data();
        let copy_w = (view.w.min(pixmap.width()) as usize) * 4;
        let copy_h = view.h.min(pixmap.height()) as usize;
        let src_stride = (pixmap.width() as usize) * 4;
        let dst_stride = (view.w as usize) * 4;
        for y in 0..copy_h {
            let s_off = y * src_stride;
            let d_off = y * dst_stride;
            data[d_off..d_off + copy_w].copy_from_slice(&src[s_off..s_off + copy_w]);
        }

        let visible_rows = dl
            .visible_row_range
            .1
            .saturating_sub(dl.visible_row_range.0)
            .saturating_add(1);
        let visible_cols = dl
            .visible_col_range
            .1
            .saturating_sub(dl.visible_col_range.0)
            .saturating_add(1);
        tracing::info!(
            name: "grid.paint",
            engine = "jadawel",
            visible_cells = u64::from(visible_rows).saturating_mul(u64::from(visible_cols)),
            duration_bucket = self.elapsed_bucket(started),
            outcome = "ok",
            "grid painted"
        );

        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            premultiplied: true,
            partial: dl.cells_truncated,
            data,
        })
    }

    fn describe(&self, window: Window, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let sess = self.session()?;
        let wb = sess.workbook();
        let sheet_idx = self.sheet_ids.index_of(self.active_sheet).unwrap_or(0);
        let sheet = wb.sheets.get(sheet_idx).ok_or(WebErrorCode::Conflict)?;
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let upserts: Vec<Node> = sheet
            .cells
            .iter()
            .skip(start)
            .take(len)
            .map(|(&(r, c), _)| Node {
                id: (u64::from(r) << 32) | u64::from(c),
                role: Role::Cell,
                rtl: sheet.right_to_left,
                text: sheet.formatted_cell_text(r, c, wb),
            })
            .collect();
        let status =
            if start.saturating_add(len) < sheet.cells.len() || sess.recalc_report().incomplete() {
                PatchStatus::Partial
            } else {
                PatchStatus::Complete
            };
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: self.fingerprint()?,
            upserts,
            removed: Vec::new(),
            focus: None,
            status,
        })
    }

    fn hit(&self, point: Point, _fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let hit = self.sheet_hit_test(&self.active_viewport, point.x, point.y)?;
        let cell = hit.hit.ok_or(WebErrorCode::Conflict)?;
        let pt = TextPoint {
            block: cell.row.0,
            byte: cell.col.0,
            affinity: Affinity::Downstream,
        };
        Ok(Selection {
            anchor: pt,
            focus: pt,
        })
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        let started = (self.telemetry_clock)();
        let sess = self.session()?;
        // Unchanged workbook returns exact original bytes without re-serialization.
        if !sess.is_dirty() && format == self.original_format && !self.original_bytes.is_empty() {
            tracing::info!(
                name: "sheet.export",
                engine = "jadawel",
                export_mode = SheetExportMode::Unchanged.as_str(),
                byte_len = self.original_bytes.len() as u64,
                duration_bucket = self.elapsed_bucket(started),
                outcome = "ok",
                "exported unchanged workbook bytes"
            );
            return Ok(self.original_bytes.clone());
        }

        // Refuse silent simplification or truncated workbook loss.
        if !self.editable || sess.ensure_editable().is_err() {
            tracing::warn!(
                name: "sheet.export",
                engine = "jadawel",
                export_mode = SheetExportMode::Refused.as_str(),
                duration_bucket = self.elapsed_bucket(started),
                outcome = "failed",
                code = WebErrorCode::UnsafeExport.as_str(),
                "refused export of truncated or non-editable workbook"
            );
            return Err(WebErrorCode::UnsafeExport);
        }

        match format {
            LocalFormat::Xlsx => {
                let bytes = write_xlsx(sess.workbook()).map_err(|e| map_jadawel_error(&e))?;
                tracing::info!(
                    name: "sheet.export",
                    engine = "jadawel",
                    export_mode = SheetExportMode::Xlsx.as_str(),
                    byte_len = bytes.len() as u64,
                    duration_bucket = self.elapsed_bucket(started),
                    outcome = "ok",
                    "exported xlsx workbook"
                );
                Ok(bytes)
            }
            LocalFormat::Ods => {
                jadawel_core::write_ods(sess.workbook()).map_err(|e| map_jadawel_error(&e))
            }
            LocalFormat::Csv | LocalFormat::Tsv
                if matches!(self.original_format, LocalFormat::Csv | LocalFormat::Tsv)
                    && sess.workbook().sheets.len() == 1 =>
            {
                let opts = CsvExportOptions {
                    delimiter: if format == LocalFormat::Tsv {
                        b'\t'
                    } else {
                        b','
                    },
                    neutralize_formula_injection: true,
                    ..CsvExportOptions::default()
                };
                let bytes =
                    write_delimited(sess.workbook(), 0, opts).map_err(|e| map_jadawel_error(&e))?;
                tracing::info!(
                    name: "sheet.export",
                    engine = "jadawel",
                    export_mode = SheetExportMode::Delimited.as_str(),
                    byte_len = bytes.len() as u64,
                    duration_bucket = self.elapsed_bucket(started),
                    outcome = "ok",
                    "exported single-sheet csv"
                );
                Ok(bytes)
            }
            _ => {
                tracing::warn!(
                    name: "sheet.export",
                    engine = "jadawel",
                    export_mode = SheetExportMode::Refused.as_str(),
                    duration_bucket = self.elapsed_bucket(started),
                    outcome = "failed",
                    code = WebErrorCode::UnsafeExport.as_str(),
                    "refused implicit lossy spreadsheet conversion"
                );
                Err(WebErrorCode::UnsafeExport)
            }
        }
    }

    fn close(&mut self) {
        self.edit = None;
        self.original_bytes.clear();
        self.layout_cache = None;
        self.fingerprint_cache = None;
        self.editable = false;
        self.cache_only = true;
    }

    fn studio_ask(&mut self, ask: &StudioAsk, _bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        match ask {
            StudioAsk::Pivot(area) => self.pivot_view(area).map(StudioView::Pivot),
            _ => Err(WebErrorCode::Unsupported),
        }
    }

    fn sheet_inspect(&self) -> Result<WorkbookSummary, WebErrorCode> {
        let sess = self.session()?;
        let wb = sess.workbook();
        let sheets = all_sheet_summaries(wb, &self.sheet_ids, self.editable);
        Ok(WorkbookSummary {
            sheets,
            active_sheet: self.active_sheet,
            editable: self.editable,
            truncated: !wb.truncation_warnings.is_empty() || wb.sheets.iter().any(|s| s.truncated),
            date_1904: wb.date_1904,
            has_external_refs: !wb.external_references.is_empty(),
            dirty: sess.is_dirty(),
            can_undo: sess.can_undo(),
            can_redo: sess.can_redo(),
            source_format: self.original_format,
            recalc: recalc_status(sess.recalc_report(), self.shows_cached()),
            fingerprint: self.fingerprint()?,
        })
    }

    fn sheet_sync_viewport(&mut self, vp: &GridViewport) -> Result<GridPatch, WebErrorCode> {
        let sheet_idx = self
            .sheet_ids
            .index_of(vp.sheet)
            .ok_or(WebErrorCode::Conflict)?;
        if vp.active_row.0 >= MAX_EXCEL_ROWS || vp.active_col.0 >= MAX_EXCEL_COLS {
            return Err(WebErrorCode::Conflict);
        }
        let (painted, selection) = {
            let workbook = self.session()?.workbook();
            let sheet = workbook
                .sheets
                .get(sheet_idx)
                .ok_or(WebErrorCode::Conflict)?;
            expand_viewport_selection(sheet, vp)
        };
        self.active_sheet = vp.sheet;
        self.active_viewport = painted;
        let layout = self.layout_for(sheet_idx)?;
        let core_vp = to_core_viewport(&painted);
        let fp = self.cached_fingerprint()?;
        let sess = self.session()?;
        let wb = sess.workbook();
        let sheet = &wb.sheets[sheet_idx];
        let dl = layout.build_display_list(wb, sheet, &core_vp, self.renderer.shaper());
        Ok(project_grid_patch(
            wb,
            vp.sheet,
            sheet_idx,
            &layout,
            &dl,
            vp.active_row.0,
            vp.active_col.0,
            sess.recalc_report(),
            self.shows_cached(),
            sess.can_undo(),
            sess.can_redo(),
            fp,
            vp.nav_epoch,
            vp.nav_seq,
            selection,
        ))
    }

    fn sheet_find_edge(
        &self,
        sheet: SheetId,
        from_row: RowId,
        from_col: ColId,
        direction: GridNavDirection,
        extend: bool,
        nav_epoch: u32,
        nav_seq: u64,
    ) -> Result<GridEdge, WebErrorCode> {
        let sheet_idx = self
            .sheet_ids
            .index_of(sheet)
            .ok_or(WebErrorCode::Conflict)?;
        if from_row.0 >= MAX_EXCEL_ROWS || from_col.0 >= MAX_EXCEL_COLS {
            return Err(WebErrorCode::Conflict);
        }
        let sess = self.session()?;
        let wb = sess.workbook();
        let sh = wb.sheets.get(sheet_idx).ok_or(WebErrorCode::Conflict)?;
        let layout = build_layout(sh, self.editable);
        let (row_index, col_index) = find_data_edge(sh, &layout, from_row.0, from_col.0, direction);
        Ok(GridEdge {
            sheet,
            row_index,
            col_index,
            extend,
            nav_epoch,
            nav_seq,
        })
    }

    fn sheet_extend_selection(
        &self,
        sheet: SheetId,
        anchor: (RowId, ColId),
        from: (RowId, ColId),
        direction: GridNavDirection,
        nav_epoch: u32,
        nav_seq: u64,
    ) -> Result<GridEdge, WebErrorCode> {
        let sheet_idx = self
            .sheet_ids
            .index_of(sheet)
            .ok_or(WebErrorCode::Conflict)?;
        let (RowId(anchor_row), ColId(anchor_col)) = anchor;
        let (RowId(from_row), ColId(from_col)) = from;
        if anchor_row.max(from_row) >= MAX_EXCEL_ROWS || anchor_col.max(from_col) >= MAX_EXCEL_COLS
        {
            return Err(WebErrorCode::Conflict);
        }
        let workbook = self.session()?.workbook();
        let sh = workbook
            .sheets
            .get(sheet_idx)
            .ok_or(WebErrorCode::Conflict)?;
        let layout = build_layout(sh, self.editable);
        let (row_index, col_index) = extend_selection(
            sh,
            &layout,
            (anchor_row, anchor_col),
            (from_row, from_col),
            direction,
        );
        Ok(GridEdge {
            sheet,
            row_index,
            col_index,
            extend: true,
            nav_epoch,
            nav_seq,
        })
    }

    fn sheet_hit_test(
        &self,
        vp: &GridViewport,
        x_px: i32,
        y_px: i32,
    ) -> Result<GridHit, WebErrorCode> {
        let sheet_idx = self
            .sheet_ids
            .index_of(vp.sheet)
            .ok_or(WebErrorCode::Conflict)?;
        let sess = self.session()?;
        let wb = sess.workbook();
        let sheet = &wb.sheets[sheet_idx];
        let layout = build_layout(sheet, self.editable);
        Ok(hit_test_grid(
            wb,
            vp.sheet,
            sheet_idx,
            &layout,
            vp,
            x_px,
            y_px,
            sess.recalc_report(),
            self.shows_cached(),
        ))
    }

    fn sheet_clipboard(&mut self, source: SheetRange, cut: bool) -> Result<String, WebErrorCode> {
        if !source.is_valid() {
            return Err(WebErrorCode::Limit);
        }
        let idx = self
            .sheet_ids
            .index_of(source.sheet)
            .ok_or(WebErrorCode::Conflict)?;
        let range = source.range;
        let layout = self.layout_for(idx)?;
        let book = self.session()?.workbook();
        let sheet = &book.sheets[idx];
        if sheet.truncated || layout.merges_truncated() {
            return Err(WebErrorCode::Limit);
        }
        if cut && (!self.editable || sheet.protected) {
            return Err(WebErrorCode::Permission);
        }
        let mut text = String::new();
        let mut has_rows = false;
        for row in range.start_row..=range.end_row {
            if sheet.filtered_out(row) || sheet.is_row_hidden(row) {
                if cut {
                    return Err(WebErrorCode::Permission);
                }
                continue;
            }
            let mut has_cols = false;
            for col in range.start_col..=range.end_col {
                if sheet.is_col_hidden(col) {
                    if cut {
                        return Err(WebErrorCode::Permission);
                    }
                    continue;
                }
                if has_cols {
                    text.push('\t');
                } else if has_rows {
                    text.push('\n');
                }
                has_cols = true;
                let merge = layout.merged_range_at(row, col);
                if let Some(m) = merge {
                    if m.start_row < range.start_row
                        || m.start_col < range.start_col
                        || m.end_row > range.end_row
                        || m.end_col > range.end_col
                    {
                        return Err(WebErrorCode::MergeSize);
                    }
                }
                // The full formatted value, never the expression or a clipped grid label.
                let value = sheet
                    .get_cell(row, col)
                    .filter(|_| merge.is_none_or(|m| m.is_anchor(row, col)))
                    .map(|cell| book.format_cell_value(&cell.value, cell.style_id))
                    .unwrap_or_default();
                if value.len() > MAX_COMMAND_TEXT_BYTES.saturating_sub(text.len())
                    || !fits_paste_input(&value)
                {
                    return Err(WebErrorCode::Limit);
                }
                if value.contains('"') || value.chars().any(char::is_control) {
                    text.push('"');
                    text.push_str(&value.replace('"', "\"\""));
                    text.push('"');
                } else {
                    text.push_str(&value);
                }
                if text.len() > MAX_COMMAND_TEXT_BYTES {
                    return Err(WebErrorCode::Limit);
                }
            }
            if !has_cols {
                return Err(WebErrorCode::Permission);
            }
            has_rows = true;
        }
        if !has_rows {
            return Err(WebErrorCode::Permission);
        }
        // A terminal newline normally ends the preceding row. Make a final
        // one-column blank explicit so a paste keeps it.
        if text.is_empty() || text.ends_with('\n') {
            text.push_str("\"\"");
        }
        paste_range(CellRef::new(source.sheet.0, 0, 0), &text)?;
        Ok(text)
    }

    fn sheet_cell_detail(&self, at: CellRef) -> Result<CellDetail, WebErrorCode> {
        let (sheet_idx, row, col) = self.sheet_ids.resolve_cell(at)?;
        let sess = self.session()?;
        let wb = sess.workbook();
        let sheet = &wb.sheets[sheet_idx];
        let layout = build_layout(sheet, self.editable);
        Ok(cell_detail_at(
            wb,
            at.sheet,
            sheet_idx,
            &layout,
            row,
            col,
            sess.recalc_report(),
            self.shows_cached(),
        ))
    }

    fn sheet_export_delimited(
        &self,
        sheet: SheetId,
        delimiter: u8,
    ) -> Result<Vec<u8>, WebErrorCode> {
        let started = (self.telemetry_clock)();
        let sheet_idx = self
            .sheet_ids
            .index_of(sheet)
            .ok_or(WebErrorCode::Conflict)?;
        let sess = self.session()?;
        if sess.ensure_editable().is_err() {
            tracing::warn!(
                name: "sheet.export",
                engine = "jadawel",
                export_mode = SheetExportMode::Refused.as_str(),
                duration_bucket = self.elapsed_bucket(started),
                outcome = "failed",
                code = WebErrorCode::UnsafeExport.as_str(),
                "refused delimited export of truncated workbook"
            );
            return Err(WebErrorCode::UnsafeExport);
        }
        let opts = CsvExportOptions {
            delimiter,
            neutralize_formula_injection: true,
            ..CsvExportOptions::default()
        };
        let bytes =
            write_delimited(sess.workbook(), sheet_idx, opts).map_err(|e| map_jadawel_error(&e))?;
        tracing::info!(
            name: "sheet.export",
            engine = "jadawel",
            export_mode = SheetExportMode::Delimited.as_str(),
            byte_len = bytes.len() as u64,
            duration_bucket = self.elapsed_bucket(started),
            outcome = "ok",
            "exported explicit delimited sheet"
        );
        Ok(bytes)
    }
}
