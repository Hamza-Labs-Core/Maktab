//! Sans-I/O Excel-compatible grid state machine: RTL visual arrows, range selection,
//! scroll normalization, zoom clamping, sheet tabs, fill and keyboard shortcuts.

use crate::jadawel::queue::SheetQueue;
use crate::jadawel::{
    normalize_numeric_control, normalize_rtl_scroll, parse_a1_jump, typed_number,
};
use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::sheet::{
    CellRef, CivilDate, ColId, GridEdge, GridEdit, GridFillDirection, GridHit, GridNavDirection,
    GridPatch, GridRange, GridViewport, RowId, SheetId, SheetTabSummary, WorkbookSummary,
    MAX_GRID_COLS, MAX_GRID_ROWS, MAX_GRID_ZOOM_Q, MIN_GRID_ZOOM_Q,
};

/// Default zoom steps matching Excel presets (25% to 400%).
const ZOOM_STEPS_PCT: [u32; 9] = [25, 50, 75, 100, 125, 150, 200, 300, 400];

/// Result of handling a keyboard event on the grid container.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GridKeyOutcome {
    Ignored,
    ViewportChanged,
    FindEdge {
        from_row: u32,
        from_col: u32,
        direction: GridNavDirection,
        extend: bool,
        nav_epoch: u32,
        nav_seq: u64,
    },
    /// `Shift+Arrow` on a sheet with merged cells, which only the worker sees in full.
    ExtendSelection {
        anchor_row: u32,
        anchor_col: u32,
        from_row: u32,
        from_col: u32,
        direction: GridNavDirection,
    },
    BeginInlineEdit {
        initial: Option<String>,
    },
    ApplyEdit(GridEdit),
}

/// Complete main-thread UI state for an open Jadawel workbook.
#[derive(Clone, Debug)]
pub struct JadawelGridState {
    pub summary: Option<WorkbookSummary>,
    pub cache_banner_dismissed: bool,
    /// The notice about saved results ended with an edit, at this scroll revision and zoom.
    /// Its room stays until one of them changes.
    pub(super) notice_room: Option<(u64, u32)>,
    pub patch: Option<GridPatch>,
    pub active_sheet: SheetId,
    pub active_row: u32,
    pub active_col: u32,
    pub sel_anchor_row: u32,
    pub sel_anchor_col: u32,
    pub sel_focus_row: u32,
    pub sel_focus_col: u32,
    pub scroll_x: u32,
    pub scroll_y: u32,
    /// Monotonic revision bumped on every local scroll offset update.
    pub(super) scroll_rev: u64,
    /// Last `scroll_rev` acknowledged by an applied `GridPatch`.
    scroll_acked_rev: u64,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub zoom_q: u32,
    pub dark: bool,
    pub arabic: bool,
    pub recovery_conflict: bool,
    pub pending_csv_confirm: Option<SheetId>,
    /// Monotonic navigation epoch incremented on workbook open/reset and worker recovery so
    /// patches from earlier sessions or crashed workers are distinguishable from fresh resets.
    pub nav_epoch: u32,
    /// Monotonic local navigation sequence echoed on `GridViewport` / `GridPatch` so late
    /// worker replies (including initial `nav_seq == 0` patches) cannot overwrite a newer
    /// active cell or draft.
    pub nav_seq: u64,
    /// Excel `End` mode toggle: the next arrow key jumps to the data edge.
    pub end_mode: bool,
    /// What the user did that has not run yet, in order.
    pub queue: SheetQueue,
}

impl Default for JadawelGridState {
    fn default() -> Self {
        Self {
            summary: None,
            cache_banner_dismissed: false,
            notice_room: None,
            patch: None,
            active_sheet: SheetId(1),
            active_row: 0,
            active_col: 0,
            sel_anchor_row: 0,
            sel_anchor_col: 0,
            sel_focus_row: 0,
            sel_focus_col: 0,
            scroll_x: 0,
            scroll_y: 0,
            scroll_rev: 0,
            scroll_acked_rev: 0,
            viewport_w: 800,
            viewport_h: 480,
            zoom_q: Viewport::UNIT_SCALE,
            dark: false,
            arabic: false,
            recovery_conflict: false,
            pending_csv_confirm: None,
            nav_epoch: 1,
            nav_seq: 0,
            end_mode: false,
            queue: SheetQueue::default(),
        }
    }
}

impl JadawelGridState {
    pub fn reset(&mut self) {
        let (dark, arabic) = (self.dark, self.arabic);
        let next_epoch = self.nav_epoch.wrapping_add(1).max(1);
        *self = Self {
            dark,
            arabic,
            nav_epoch: next_epoch,
            ..Self::default()
        };
    }

    /// Advance the navigation epoch on worker recovery so in-flight patches or edge replies
    /// from the crashed worker generation are ignored while preserving the active cell.
    pub fn on_worker_restarted(&mut self) {
        self.forget_confirmation();
        self.nav_epoch = self.nav_epoch.wrapping_add(1).max(1);
        self.nav_seq = 0;
        self.end_mode = false;
        self.forget_requests();
    }

    pub fn active_tab(&self) -> Option<&SheetTabSummary> {
        let summary = self.summary.as_ref()?;
        summary
            .sheets
            .iter()
            .find(|s| s.id == self.active_sheet)
            .or_else(|| summary.sheets.first())
    }

    pub fn is_rtl(&self) -> bool {
        self.sheet_patch()
            .map(|p| p.rtl)
            .or_else(|| self.active_tab().map(|t| t.rtl))
            .unwrap_or(false)
    }

    pub fn is_protected(&self) -> bool {
        self.sheet_patch()
            .map(|p| p.protected)
            .or_else(|| self.active_tab().map(|t| t.protected))
            .unwrap_or(false)
    }

    pub fn is_editable(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.editable) && !self.is_protected()
    }

    pub fn is_truncated(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.truncated)
    }

    pub fn active_cell(&self) -> CellRef {
        CellRef {
            sheet: self.active_sheet,
            row: RowId(self.active_row),
            col: ColId(self.active_col),
        }
    }

    pub fn max_rows(&self) -> u32 {
        self.sheet_patch()
            .map(|p| p.total_rows)
            .or_else(|| self.active_tab().map(|t| t.row_count))
            .unwrap_or(MAX_GRID_ROWS)
            .clamp(1, MAX_GRID_ROWS)
    }

    pub fn max_cols(&self) -> u32 {
        self.sheet_patch()
            .map(|p| p.total_cols)
            .or_else(|| self.active_tab().map(|t| t.col_count))
            .unwrap_or(MAX_GRID_COLS)
            .clamp(1, MAX_GRID_COLS)
    }

    pub fn zoom_percent(&self) -> u32 {
        ((u64::from(self.zoom_q) * 100 + u64::from(Viewport::UNIT_SCALE) / 2)
            / u64::from(Viewport::UNIT_SCALE)) as u32
    }

    pub fn set_zoom_percent_input(&mut self, raw: &str) -> bool {
        let norm = normalize_numeric_control(raw);
        let trimmed = norm.trim().trim_end_matches('%').trim();
        let Some(pct) = typed_number(trimmed) else {
            return false;
        };
        if !pct.is_finite() {
            return false;
        }
        let clamped = pct.clamp(25.0, 400.0);
        let q = ((clamped / 100.0) * f64::from(Viewport::UNIT_SCALE)).round() as u32;
        self.zoom_q = q.clamp(MIN_GRID_ZOOM_Q, MAX_GRID_ZOOM_Q);
        true
    }

    pub fn zoom_in(&mut self) -> bool {
        let cur = self.zoom_percent();
        let next = ZOOM_STEPS_PCT
            .iter()
            .copied()
            .find(|&step| step > cur)
            .unwrap_or(400);
        let q = ((u64::from(next) * u64::from(Viewport::UNIT_SCALE)) / 100) as u32;
        let q = q.clamp(MIN_GRID_ZOOM_Q, MAX_GRID_ZOOM_Q);
        if q == self.zoom_q {
            return false;
        }
        self.zoom_q = q;
        true
    }

    pub fn zoom_out(&mut self) -> bool {
        let cur = self.zoom_percent();
        let next = ZOOM_STEPS_PCT
            .iter()
            .rev()
            .copied()
            .find(|&step| step < cur)
            .unwrap_or(25);
        let q = ((u64::from(next) * u64::from(Viewport::UNIT_SCALE)) / 100) as u32;
        let q = q.clamp(MIN_GRID_ZOOM_Q, MAX_GRID_ZOOM_Q);
        if q == self.zoom_q {
            return false;
        }
        self.zoom_q = q;
        true
    }

    /// Whether the room of the notice about saved results stays empty, so the sheet does not
    /// move under the pointer. It is given back when the sheet moves anyway: on scrolling, on
    /// another sheet or zoom, for another notice, and after saving.
    pub fn keeps_notice_room(&self) -> bool {
        !self.cache_banner_dismissed && self.notice_room == Some((self.scroll_rev, self.zoom_q))
    }

    fn scroll_dirty(&self) -> bool {
        self.scroll_rev != self.scroll_acked_rev
    }

    fn mark_scroll_dirty(&mut self) {
        self.scroll_rev = self.scroll_rev.wrapping_add(1);
    }

    /// Update cached CSS viewport dimensions when valid (`>= 64px`). Returns `true` if
    /// either dimension changed.
    pub fn set_viewport_size(&mut self, width_px: u32, height_px: u32) -> bool {
        if width_px < 64 || height_px < 64 {
            return false;
        }
        if self.viewport_w == width_px && self.viewport_h == height_px {
            return false;
        }
        self.viewport_w = width_px;
        self.viewport_h = height_px;
        true
    }

    /// Whether `Tab` / `Shift+Tab` is at the sheet's horizontal boundary and should release
    /// keyboard focus to surrounding controls instead of trapping focus inside the grid.
    pub fn tab_exits_grid(&self, shift: bool) -> bool {
        if self.is_waiting() {
            return false;
        }
        let (_, amc0, _, amc1) = self.merge_bounds_at(self.active_row, self.active_col);
        if shift {
            amc0 == 0
        } else {
            amc1 >= self.max_cols().saturating_sub(1)
        }
    }

    pub fn set_scroll_from_dom(&mut self, raw_scroll_left: f64, raw_scroll_top: f64) {
        self.scroll_x = normalize_rtl_scroll(raw_scroll_left);
        self.scroll_y = if raw_scroll_top.is_finite() {
            raw_scroll_top
                .max(0.0)
                .round()
                .clamp(0.0, f64::from(u32::MAX)) as u32
        } else {
            0
        };
        self.mark_scroll_dirty();
    }

    pub fn scroll_by(&mut self, delta_x: i32, delta_y: i32) {
        // In RTL sheets, scrolling left visually (negative delta_x) advances logical columns.
        let logical_dx = if self.is_rtl() { -delta_x } else { delta_x };
        self.scroll_x = if logical_dx >= 0 {
            self.scroll_x.saturating_add(logical_dx as u32)
        } else {
            self.scroll_x.saturating_sub(logical_dx.unsigned_abs())
        };
        self.scroll_y = if delta_y >= 0 {
            self.scroll_y.saturating_add(delta_y as u32)
        } else {
            self.scroll_y.saturating_sub(delta_y.unsigned_abs())
        };
        self.mark_scroll_dirty();
    }

    pub(super) fn bump_nav_seq(&mut self) {
        self.nav_seq = self.nav_seq.wrapping_add(1).max(1);
    }

    /// Confirmed active cell `(row, col)` whose worker `GridPatch` (including formula bar
    /// raw text) has landed; falls back to the local active cell before the first patch.
    pub fn confirmed_active_coords(&self) -> (u32, u32) {
        match &self.patch {
            Some(patch) => (patch.active_row_index, patch.active_col_index),
            None => (self.active_row, self.active_col),
        }
    }

    pub fn select_cell(&mut self, row: u32, col: u32, extend: bool) {
        let r = row.min(self.max_rows().saturating_sub(1));
        let c = col.min(self.max_cols().saturating_sub(1));
        self.end_mode = false;
        let (target_r, target_c) = if extend {
            self.sel_focus_row = r;
            self.sel_focus_col = c;
            (r, c)
        } else {
            // Entering a merged region from any side selects its top-left anchor, matching
            // Excel so hidden merged followers can never become active or receive edits.
            let (mr0, mc0, _, _) = self.merge_bounds_at(r, c);
            self.active_row = mr0;
            self.active_col = mc0;
            self.sel_anchor_row = mr0;
            self.sel_anchor_col = mc0;
            self.sel_focus_row = mr0;
            self.sel_focus_col = mc0;
            (mr0, mc0)
        };
        self.bump_nav_seq();
        self.ensure_cell_in_scroll_view(target_r, target_c);
    }

    /// Move the active cell after a formula-bar or inline commit (`Enter` / `Shift+Enter` /
    /// `Tab` / `Shift+Tab`), stepping past any merged range edge rather than into a hidden cell.
    pub fn move_after_commit(&mut self, move_row: i32, move_col: i32) {
        let (mr0, mc0, mr1, mc1) = self.merge_bounds_at(self.active_row, self.active_col);
        let max_r = self.max_rows().saturating_sub(1);
        let max_c = self.max_cols().saturating_sub(1);
        let nr = if move_row > 0 {
            mr1.saturating_add(move_row as u32).min(max_r)
        } else if move_row < 0 {
            mr0.saturating_sub(move_row.unsigned_abs())
        } else {
            self.active_row
        };
        let nc = if move_col > 0 {
            mc1.saturating_add(move_col as u32).min(max_c)
        } else if move_col < 0 {
            mc0.saturating_sub(move_col.unsigned_abs())
        } else {
            self.active_col
        };
        self.select_cell(nr, nc, false);
    }

    pub fn jump_to_a1(&mut self, raw: &str) -> bool {
        let Some((row, col)) = parse_a1_jump(raw) else {
            return false;
        };
        self.select_cell(row, col, false);
        true
    }

    pub fn select_sheet(&mut self, sheet: SheetId) -> bool {
        if self.active_sheet == sheet {
            return false;
        }
        if !self
            .summary
            .as_ref()
            .is_some_and(|s| s.sheets.iter().any(|t| t.id == sheet))
        {
            return false;
        }
        self.active_sheet = sheet;
        self.active_row = 0;
        self.active_col = 0;
        self.sel_anchor_row = 0;
        self.sel_anchor_col = 0;
        self.sel_focus_row = 0;
        self.sel_focus_col = 0;
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.scroll_rev = self.scroll_rev.wrapping_add(1);
        self.scroll_acked_rev = self.scroll_rev;
        self.end_mode = false;
        self.bump_nav_seq();
        true
    }

    pub fn on_summary(&mut self, summary: WorkbookSummary) {
        if !summary.sheets.iter().any(|s| s.id == self.active_sheet) {
            self.active_sheet = summary.active_sheet;
            self.active_row = 0;
            self.active_col = 0;
            self.sel_anchor_row = 0;
            self.sel_anchor_col = 0;
            self.sel_focus_row = 0;
            self.sel_focus_col = 0;
        }
        self.summary = Some(summary);
    }

    /// Apply a worker [`GridPatch`]. Returns `false` and leaves the active cell untouched
    /// when `patch` comes from a stale epoch or an earlier navigation sequence (including a
    /// late initial `nav_seq == 0` patch after the user has already moved).
    pub fn on_patch(&mut self, patch: GridPatch) -> bool {
        if patch.nav_epoch != self.nav_epoch || patch.nav_seq != self.nav_seq {
            return false;
        }
        let has_range =
            self.sel_anchor_row != self.sel_focus_row || self.sel_anchor_col != self.sel_focus_col;
        self.active_sheet = patch.sheet;
        self.active_row = patch.active_row_index;
        self.active_col = patch.active_col_index;
        if !has_range {
            self.sel_anchor_row = patch.active_row_index;
            self.sel_anchor_col = patch.active_col_index;
            self.sel_focus_row = patch.active_row_index;
            self.sel_focus_col = patch.active_col_index;
        }
        let was_cached = self.patch.as_ref().is_some_and(|p| p.recalc.cache_only);
        if was_cached && !patch.recalc.cache_only {
            self.notice_room = Some((self.scroll_rev, self.zoom_q));
        }
        self.patch = Some(patch);
        if let Some(acked_rev) = self.queue.take_answered_scroll_rev() {
            self.scroll_acked_rev = acked_rev;
        } else if !self.queue.has_pending_view() {
            self.scroll_acked_rev = self.scroll_rev;
        }
        self.view_arrived();
        true
    }

    /// Apply a worker whole-sheet `FindEdge` result if it matches the active sheet, epoch
    /// and navigation sequence (rejecting late replies superseded by newer user input).
    pub fn on_edge(&mut self, edge: &GridEdge) -> bool {
        if edge.sheet != self.active_sheet
            || edge.nav_epoch != self.nav_epoch
            || edge.nav_seq != self.nav_seq
        {
            return false;
        }
        self.select_cell(edge.row_index, edge.col_index, edge.extend);
        self.jump_answered();
        true
    }

    pub fn on_hit(&mut self, hit: &GridHit, extend: bool) -> bool {
        let Some(cell) = hit.hit else {
            return false;
        };
        if cell.sheet != self.active_sheet {
            return false;
        }
        self.select_cell(hit.row_index, hit.col_index, extend);
        true
    }

    /// The selection, grown to whole merged cells: as the worker reported it, or from the
    /// merges on screen until it does. The worker refuses a fill that still ends inside a merge.
    pub fn selection_bounds(&self) -> (u32, u32, u32, u32) {
        let raw = GridRange::spanning(
            (self.sel_anchor_row, self.sel_anchor_col),
            (self.sel_focus_row, self.sel_focus_col),
        );
        let range = match self.sheet_patch() {
            Some(p) if p.nav_epoch == self.nav_epoch && p.nav_seq == self.nav_seq => p.selection,
            Some(p) => raw.expanded(p.cells.iter().filter_map(|cell| {
                cell.merge.map(|span| GridRange {
                    start_row: cell.row_index,
                    start_col: cell.col_index,
                    end_row: cell
                        .row_index
                        .saturating_add(span.row_span.saturating_sub(1)),
                    end_col: cell
                        .col_index
                        .saturating_add(span.col_span.saturating_sub(1)),
                })
            })),
            None => raw,
        };
        (
            range.start_row,
            range.start_col,
            range.end_row,
            range.end_col,
        )
    }

    /// The last patch, if it shows the active sheet.
    fn sheet_patch(&self) -> Option<&GridPatch> {
        self.patch.as_ref().filter(|p| p.sheet == self.active_sheet)
    }

    /// Whether `Shift+Arrow` could meet a merged cell. A sheet that has not been shown yet
    /// might have some.
    fn may_have_merges(&self) -> bool {
        self.patch.is_some() && self.sheet_patch().is_none_or(|p| p.has_merges)
    }

    pub fn to_viewport(&self) -> GridViewport {
        GridViewport {
            sheet: self.active_sheet,
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            width_px: self.viewport_w.max(64),
            height_px: self.viewport_h.max(64),
            zoom_q: self.zoom_q.clamp(MIN_GRID_ZOOM_Q, MAX_GRID_ZOOM_Q),
            active_row: RowId(self.active_row),
            active_col: ColId(self.active_col),
            sel_anchor_row: self.sel_anchor_row,
            sel_anchor_col: self.sel_anchor_col,
            sel_focus_row: self.sel_focus_row,
            sel_focus_col: self.sel_focus_col,
            dark: self.dark,
            arabic: self.arabic,
            nav_epoch: self.nav_epoch,
            nav_seq: self.nav_seq,
        }
    }

    /// Handle Excel-compatible keyboard navigation, selection, fill, undo/redo and recalc.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_key(
        &mut self,
        key: &str,
        ctrl_or_meta: bool,
        shift: bool,
        alt: bool,
        composing: bool,
        date: CivilDate,
    ) -> GridKeyOutcome {
        if composing || alt {
            return GridKeyOutcome::Ignored;
        }
        let rtl = self.is_rtl();
        let max_r = self.max_rows().saturating_sub(1);
        let max_c = self.max_cols().saturating_sub(1);
        let cur_r = if shift {
            self.sel_focus_row
        } else {
            self.active_row
        };
        let cur_c = if shift {
            self.sel_focus_col
        } else {
            self.active_col
        };

        if ctrl_or_meta {
            match key {
                "z" | "Z" if shift => {
                    if self.is_editable() && self.patch.as_ref().is_some_and(|p| p.can_redo) {
                        return GridKeyOutcome::ApplyEdit(GridEdit::Redo { date: Some(date) });
                    }
                    return GridKeyOutcome::Ignored;
                }
                "z" | "Z" => {
                    if self.is_editable() && self.patch.as_ref().is_some_and(|p| p.can_undo) {
                        return GridKeyOutcome::ApplyEdit(GridEdit::Undo);
                    }
                    return GridKeyOutcome::Ignored;
                }
                "y" | "Y" => {
                    if self.is_editable() && self.patch.as_ref().is_some_and(|p| p.can_redo) {
                        return GridKeyOutcome::ApplyEdit(GridEdit::Redo { date: Some(date) });
                    }
                    return GridKeyOutcome::Ignored;
                }
                "d" | "D" => {
                    // Excel Fill Down: multi-row fills each column from its own top cell;
                    // single-row (row > 0) fills from the row directly above.
                    if !self.is_editable() {
                        return GridKeyOutcome::Ignored;
                    }
                    let (r0, c0, r1, c1) = self.selection_bounds();
                    if r1 > r0 || r0 > 0 {
                        return GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
                            sheet: self.active_sheet,
                            start_row: RowId(r0),
                            start_col: ColId(c0),
                            end_row: RowId(r1),
                            end_col: ColId(c1),
                            direction: GridFillDirection::Down,
                            date,
                        });
                    }
                    return GridKeyOutcome::Ignored;
                }
                "r" | "R" => {
                    // Excel Fill Right: multi-col fills each row from its own left cell;
                    // single-col (col > 0) fills from the column directly left.
                    if !self.is_editable() {
                        return GridKeyOutcome::Ignored;
                    }
                    let (r0, c0, r1, c1) = self.selection_bounds();
                    if c1 > c0 || c0 > 0 {
                        return GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
                            sheet: self.active_sheet,
                            start_row: RowId(r0),
                            start_col: ColId(c0),
                            end_row: RowId(r1),
                            end_col: ColId(c1),
                            direction: GridFillDirection::Right,
                            date,
                        });
                    }
                    return GridKeyOutcome::Ignored;
                }
                "Home" => {
                    self.select_cell(0, 0, shift);
                    return GridKeyOutcome::ViewportChanged;
                }
                "End" => {
                    let (last_r, last_c) = self.used_last_cell();
                    self.select_cell(last_r, last_c, shift);
                    return GridKeyOutcome::ViewportChanged;
                }
                "ArrowUp" => {
                    self.end_mode = false;
                    self.bump_nav_seq();
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction: GridNavDirection::Up,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                "ArrowDown" => {
                    self.end_mode = false;
                    self.bump_nav_seq();
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction: GridNavDirection::Down,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                "ArrowLeft" => {
                    self.end_mode = false;
                    self.bump_nav_seq();
                    let direction = if rtl {
                        GridNavDirection::Right
                    } else {
                        GridNavDirection::Left
                    };
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                "ArrowRight" => {
                    self.end_mode = false;
                    self.bump_nav_seq();
                    let direction = if rtl {
                        GridNavDirection::Left
                    } else {
                        GridNavDirection::Right
                    };
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                "+" | "=" => {
                    if self.zoom_in() {
                        return GridKeyOutcome::ViewportChanged;
                    }
                    return GridKeyOutcome::Ignored;
                }
                "-" => {
                    if self.zoom_out() {
                        return GridKeyOutcome::ViewportChanged;
                    }
                    return GridKeyOutcome::Ignored;
                }
                "0" => {
                    self.zoom_q = Viewport::UNIT_SCALE;
                    return GridKeyOutcome::ViewportChanged;
                }
                _ => return GridKeyOutcome::Ignored,
            }
        }

        if key == "End" {
            self.end_mode = !self.end_mode;
            return GridKeyOutcome::ViewportChanged;
        }
        let end_jump = self.end_mode;
        self.end_mode = false;
        let (mr0, mc0, mr1, mc1) = self.merge_bounds_at(cur_r, cur_c);

        if shift && !end_jump && self.may_have_merges() {
            let direction = match key {
                "ArrowUp" => Some(GridNavDirection::Up),
                "ArrowDown" => Some(GridNavDirection::Down),
                "ArrowLeft" if rtl => Some(GridNavDirection::Right),
                "ArrowLeft" => Some(GridNavDirection::Left),
                "ArrowRight" if rtl => Some(GridNavDirection::Left),
                "ArrowRight" => Some(GridNavDirection::Right),
                _ => None,
            };
            if let Some(direction) = direction {
                self.bump_nav_seq();
                return GridKeyOutcome::ExtendSelection {
                    anchor_row: self.sel_anchor_row,
                    anchor_col: self.sel_anchor_col,
                    from_row: cur_r,
                    from_col: cur_c,
                    direction,
                };
            }
        }

        match key {
            "ArrowUp" => {
                if end_jump {
                    self.bump_nav_seq();
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction: GridNavDirection::Up,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                let base = if shift { cur_r } else { mr0 };
                self.select_cell(base.saturating_sub(1), cur_c, shift);
                GridKeyOutcome::ViewportChanged
            }
            "ArrowDown" => {
                if end_jump {
                    self.bump_nav_seq();
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction: GridNavDirection::Down,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                let base = if shift { cur_r } else { mr1 };
                self.select_cell(base.saturating_add(1).min(max_r), cur_c, shift);
                GridKeyOutcome::ViewportChanged
            }
            // Visual arrows respect RTL sheet direction: in RTL, ArrowLeft advances logically.
            "ArrowLeft" => {
                if end_jump {
                    self.bump_nav_seq();
                    let direction = if rtl {
                        GridNavDirection::Right
                    } else {
                        GridNavDirection::Left
                    };
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                let nc = if rtl {
                    let base = if shift { cur_c } else { mc1 };
                    base.saturating_add(1).min(max_c)
                } else {
                    let base = if shift { cur_c } else { mc0 };
                    base.saturating_sub(1)
                };
                self.select_cell(cur_r, nc, shift);
                GridKeyOutcome::ViewportChanged
            }
            "ArrowRight" => {
                if end_jump {
                    self.bump_nav_seq();
                    let direction = if rtl {
                        GridNavDirection::Left
                    } else {
                        GridNavDirection::Right
                    };
                    return GridKeyOutcome::FindEdge {
                        from_row: cur_r,
                        from_col: cur_c,
                        direction,
                        extend: shift,
                        nav_epoch: self.nav_epoch,
                        nav_seq: self.nav_seq,
                    };
                }
                let nc = if rtl {
                    let base = if shift { cur_c } else { mc0 };
                    base.saturating_sub(1)
                } else {
                    let base = if shift { cur_c } else { mc1 };
                    base.saturating_add(1).min(max_c)
                };
                self.select_cell(cur_r, nc, shift);
                GridKeyOutcome::ViewportChanged
            }
            "Tab" => {
                let (_, amc0, _, amc1) = self.merge_bounds_at(self.active_row, self.active_col);
                if shift {
                    if amc0 == 0 {
                        return GridKeyOutcome::Ignored;
                    }
                    self.select_cell(self.active_row, amc0 - 1, false);
                } else {
                    if amc1 >= max_c {
                        return GridKeyOutcome::Ignored;
                    }
                    self.select_cell(self.active_row, amc1 + 1, false);
                }
                GridKeyOutcome::ViewportChanged
            }
            "Enter" => {
                let (amr0, _, amr1, _) = self.merge_bounds_at(self.active_row, self.active_col);
                let next_r = if shift {
                    amr0.saturating_sub(1)
                } else {
                    amr1.saturating_add(1).min(max_r)
                };
                self.select_cell(next_r, self.active_col, false);
                GridKeyOutcome::ViewportChanged
            }
            "Home" => {
                self.select_cell(cur_r, 0, shift);
                GridKeyOutcome::ViewportChanged
            }
            "PageDown" => {
                let step = self.visible_row_step();
                self.select_cell(cur_r.saturating_add(step).min(max_r), cur_c, shift);
                GridKeyOutcome::ViewportChanged
            }
            "PageUp" => {
                let step = self.visible_row_step();
                self.select_cell(cur_r.saturating_sub(step), cur_c, shift);
                GridKeyOutcome::ViewportChanged
            }
            "F2" => {
                if self.is_editable() {
                    GridKeyOutcome::BeginInlineEdit { initial: None }
                } else {
                    GridKeyOutcome::Ignored
                }
            }
            "F9" => {
                if self.is_editable() {
                    GridKeyOutcome::ApplyEdit(GridEdit::Recalculate { date })
                } else {
                    GridKeyOutcome::Ignored
                }
            }
            "Delete" | "Backspace" => {
                if !self.is_editable() {
                    return GridKeyOutcome::Ignored;
                }
                let (r0, c0, r1, c1) = self.selection_bounds();
                GridKeyOutcome::ApplyEdit(GridEdit::ClearRange {
                    sheet: self.active_sheet,
                    start_row: RowId(r0),
                    start_col: ColId(c0),
                    end_row: RowId(r1),
                    end_col: ColId(c1),
                    date,
                })
            }
            other if other.chars().count() == 1 && !other.chars().all(char::is_control) => {
                if self.is_editable() {
                    GridKeyOutcome::BeginInlineEdit {
                        initial: Some(other.to_owned()),
                    }
                } else {
                    GridKeyOutcome::Ignored
                }
            }
            _ => GridKeyOutcome::Ignored,
        }
    }

    fn merge_bounds_at(&self, row: u32, col: u32) -> (u32, u32, u32, u32) {
        if let Some(patch) = self.sheet_patch() {
            for cell in &patch.cells {
                if let Some(span) = cell.merge {
                    let r1 = cell
                        .row_index
                        .saturating_add(span.row_span.saturating_sub(1));
                    let c1 = cell
                        .col_index
                        .saturating_add(span.col_span.saturating_sub(1));
                    if row >= cell.row_index && row <= r1 && col >= cell.col_index && col <= c1 {
                        return (cell.row_index, cell.col_index, r1, c1);
                    }
                }
            }
            // Fallback for an active merge whose anchor is guaranteed by the worker to be
            // `(patch.active_row_index, patch.active_col_index)`.
            if let Some(span) = patch.active_merge {
                let ar0 = patch.active_row_index;
                let ac0 = patch.active_col_index;
                let ar1 = ar0.saturating_add(span.row_span.saturating_sub(1));
                let ac1 = ac0.saturating_add(span.col_span.saturating_sub(1));
                if row >= ar0 && row <= ar1 && col >= ac0 && col <= ac1 {
                    return (ar0, ac0, ar1, ac1);
                }
            }
        }
        (row, col, row, col)
    }

    fn used_last_cell(&self) -> (u32, u32) {
        let mut last_r = 0u32;
        let mut last_c = 0u32;
        if let Some(patch) = self.sheet_patch() {
            for cell in &patch.cells {
                if !cell.display.is_empty() || cell.is_formula {
                    last_r = last_r.max(cell.row_index);
                    last_c = last_c.max(cell.col_index);
                }
            }
        }
        if let Some(tab) = self.active_tab() {
            if tab.row_count > 0 {
                last_r = last_r.max(tab.row_count.saturating_sub(1));
            }
            if tab.col_count > 0 {
                last_c = last_c.max(tab.col_count.saturating_sub(1));
            }
        }
        (
            last_r.min(self.max_rows().saturating_sub(1)),
            last_c.min(self.max_cols().saturating_sub(1)),
        )
    }

    fn visible_row_step(&self) -> u32 {
        self.sheet_patch()
            .map(|p| p.visible_row_end.saturating_sub(p.visible_row_start).max(1))
            .unwrap_or(16)
    }

    fn ensure_cell_in_scroll_view(&mut self, row: u32, col: u32) {
        let Some(patch) = self.sheet_patch().map(|p| ViewSpan {
            frozen_rows: p.frozen_rows,
            frozen_cols: p.frozen_cols,
            visible_row_start: p.visible_row_start,
            visible_row_end: p.visible_row_end,
            visible_col_start: p.visible_col_start,
            visible_col_end: p.visible_col_end,
        }) else {
            return;
        };
        let (vis_r0, vis_r1, vis_c0, vis_c1) = if self.scroll_dirty() {
            let row_span = patch
                .visible_row_end
                .saturating_sub(patch.visible_row_start);
            let col_span = patch
                .visible_col_end
                .saturating_sub(patch.visible_col_start);
            let r0 = patch.frozen_rows.saturating_add(self.scroll_y / 24);
            let c0 = patch.frozen_cols.saturating_add(self.scroll_x / 64);
            (
                r0,
                r0.saturating_add(row_span),
                c0,
                c0.saturating_add(col_span),
            )
        } else {
            (
                patch.visible_row_start,
                patch.visible_row_end,
                patch.visible_col_start,
                patch.visible_col_end,
            )
        };
        if row >= patch.frozen_rows {
            if row < vis_r0 {
                self.scroll_y = row.saturating_sub(patch.frozen_rows).saturating_mul(24);
                self.mark_scroll_dirty();
            } else if row > vis_r1 {
                let span = vis_r1.saturating_sub(vis_r0);
                let top = row.saturating_sub(span).saturating_sub(patch.frozen_rows);
                self.scroll_y = top.saturating_mul(24);
                self.mark_scroll_dirty();
            }
        }
        if col >= patch.frozen_cols {
            if col < vis_c0 {
                self.scroll_x = col.saturating_sub(patch.frozen_cols).saturating_mul(64);
                self.mark_scroll_dirty();
            } else if col > vis_c1 {
                let span = vis_c1.saturating_sub(vis_c0);
                let lead = col.saturating_sub(span).saturating_sub(patch.frozen_cols);
                self.scroll_x = lead.saturating_mul(64);
                self.mark_scroll_dirty();
            }
        }
    }
}

/// The part of the sheet on screen, as the worker last described it.
struct ViewSpan {
    frozen_rows: u32,
    frozen_cols: u32,
    visible_row_start: u32,
    visible_row_end: u32,
    visible_col_start: u32,
    visible_col_end: u32,
}
