//! S01-05 web shell unit tests for Jadawel grid keyboard nav, RTL visual arrows,
//! formula bar bidi isolation, Arabic-Indic numeric controls, IME single commit,
//! paste sanitization, ARIA grid projection and bilingual strings.

use maktab_protocol::web::frame::{
    engine_release, release_tag, Caps, Command, Envelope, Meta, PixelMode, Reply,
    MAX_COMMAND_TEXT_BYTES, PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::pack::{PackId, PackRef};
use maktab_protocol::web::sheet::{
    CellRef, CellSpan, CellSummary, CellValueState, CivilDate, ColId, GridEdge, GridEdit,
    GridFillDirection, GridNavDirection, GridPatch, GridRange, RecalcStatus, RowId, SheetId,
    SheetTabSummary, StaleReason, WorkbookSummary,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_web::jadawel::formula_bar::{FormulaBarState, FormulaCommitAction};
use maktab_web::jadawel::grid::{GridKeyOutcome, JadawelGridState};
use maktab_web::jadawel::queue::{
    is_cell_block, paste_rows, ClickRequest, Dropped, NavKind, NavRequest, RefusedWhy, SheetEffect,
    SheetInput, SheetKey, MAX_QUEUED_STEPS,
};
use maktab_web::jadawel::semantics::{
    announce_active_cell, announce_recalc_status, cell_dom_id, cell_state_label,
    project_accessible_rows, project_accessible_rows_with_selection, sheet_dropped,
    sheet_edit_refusal, sheet_leave_out, sheet_not_saved, sheet_save_refusal, sheet_stale_save,
    stale_reason_text,
};
use maktab_web::jadawel::{
    a1_address, normalize_numeric_control, normalize_rtl_scroll, parse_a1_jump,
};
use maktab_web::locale::{verify_locale_key_parity, Locale, LocaleStrings};
use maktab_web::recovery::DocSource;
use maktab_web::supervisor::{Arrived, Stage, WorkerSupervisor};

fn sample_summary(rtl: bool, editable: bool, protected: bool) -> WorkbookSummary {
    WorkbookSummary {
        sheets: vec![
            SheetTabSummary {
                id: SheetId(1),
                index: 0,
                name: if rtl {
                    "ورقة 1".into()
                } else {
                    "Sheet1".into()
                },
                rtl,
                protected,
                truncated: false,
                frozen_rows: 1,
                frozen_cols: 1,
                row_count: 1_048_576,
                col_count: 16_384,
                total_width_px: 1_048_576,
                total_height_px: 25_165_824,
                header_col_width: 72,
                header_row_height: 24,
            },
            SheetTabSummary {
                id: SheetId(2),
                index: 1,
                name: "Sheet2".into(),
                rtl: false,
                protected: false,
                truncated: false,
                frozen_rows: 0,
                frozen_cols: 0,
                row_count: 1_048_576,
                col_count: 16_384,
                total_width_px: 1_048_576,
                total_height_px: 25_165_824,
                header_col_width: 72,
                header_row_height: 24,
            },
        ],
        active_sheet: SheetId(1),
        editable,
        truncated: false,
        date_1904: false,
        has_external_refs: false,
        dirty: false,
        can_undo: true,
        can_redo: true,
        source_format: LocalFormat::Xlsx,
        recalc: RecalcStatus {
            evaluated: 0,
            circular: 0,
            unsupported: 0,
            timed_out: false,
            incomplete: false,
            cache_only: true,
            stale: false,
        },
        fingerprint: [1; 32],
    }
}

#[test]
fn rtl_visual_arrows_and_shift_range_selection_match_excel() {
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let mut grid = JadawelGridState::default();
    grid.on_summary(sample_summary(true, true, false));
    assert!(grid.is_rtl());

    // In RTL, ArrowLeft moves visually left = logically col + 1 (A1 -> B1).
    assert_eq!(
        grid.handle_key("ArrowLeft", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((grid.active_row, grid.active_col), (0, 1));

    // Shift+ArrowDown extends selection without moving anchor.
    assert_eq!(
        grid.handle_key("ArrowDown", false, true, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!(grid.selection_bounds(), (0, 1, 1, 1));

    // Ctrl+D emits batched FillRange Down for the full selection.
    assert_eq!(
        grid.handle_key("d", true, false, false, false, date),
        GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
            sheet: SheetId(1),
            start_row: RowId(0),
            start_col: ColId(1),
            end_row: RowId(1),
            end_col: ColId(1),
            direction: GridFillDirection::Down,
            date,
        })
    );
    // Single-row Ctrl+D on row > 0 fills from the row above.
    grid.select_cell(2, 1, false);
    assert_eq!(
        grid.handle_key("d", true, false, false, false, date),
        GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
            sheet: SheetId(1),
            start_row: RowId(2),
            start_col: ColId(1),
            end_row: RowId(2),
            end_col: ColId(1),
            direction: GridFillDirection::Down,
            date,
        })
    );
    // Single-col Ctrl+R on col > 0 fills from the column left.
    assert_eq!(
        grid.handle_key("r", true, false, false, false, date),
        GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
            sheet: SheetId(1),
            start_row: RowId(2),
            start_col: ColId(1),
            end_row: RowId(2),
            end_col: ColId(1),
            direction: GridFillDirection::Right,
            date,
        })
    );
    grid.select_cell(0, 1, false);

    // ArrowRight moves visually right = logically col - 1 (B1 -> A1).
    assert_eq!(
        grid.handle_key("ArrowRight", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((grid.active_row, grid.active_col), (0, 0));

    // RTL scroll normalization always yields positive logical offset.
    assert_eq!(normalize_rtl_scroll(-240.4), 240);
    assert_eq!(normalize_rtl_scroll(128.0), 128);
    assert_eq!(normalize_rtl_scroll(f64::NAN), 0);
}

#[test]
fn arabic_indic_numeric_controls_work_without_mutating_formula_strings() {
    let mut grid = JadawelGridState::default();
    grid.on_summary(sample_summary(true, true, false));

    // Arabic-Indic zoom % control: "١٥٠%" -> 150%.
    assert!(grid.set_zoom_percent_input("١٥٠%"));
    assert_eq!(grid.zoom_percent(), 150);
    // Clamped to 25%..=400%.
    assert!(grid.set_zoom_percent_input("٩٠٠"));
    assert_eq!(grid.zoom_percent(), 400);
    assert!(grid.set_zoom_percent_input("١٠"));
    assert_eq!(grid.zoom_percent(), 25);

    // Name box accepts Arabic-Indic row digits.
    assert_eq!(parse_a1_jump("B١٢"), Some((11, 1)));
    assert_eq!(a1_address(11, 1), "B12");
    assert_eq!(normalize_numeric_control("١٢٣"), "123");

    // Quoted strings and Arabic cell text remain untouched in the formula bar!
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let mut fb = FormulaBarState::default();
    fb.hydrate(CellRef::new(1, 0, 0), "");
    fb.on_composition_start();
    fb.on_input("مَبْلَغ ١٢٣".into());
    // Enter while composing must NOT commit.
    assert_eq!(
        fb.handle_key("Enter", false, true, true, date),
        FormulaCommitAction::None
    );
    fb.on_composition_end("مَبْلَغ ١٢٣".into());
    assert_eq!(fb.input_dir(true), "rtl");

    // Commit once after composition ends, preserving Arabic-Indic digits verbatim.
    assert_eq!(
        fb.handle_key("Enter", false, false, true, date),
        FormulaCommitAction::Commit {
            edit: GridEdit::SetInput {
                at: CellRef::new(1, 0, 0),
                raw: "مَبْلَغ ١٢٣".into(),
                date,
            },
            move_row: 1,
            move_col: 0,
        }
    );
    // Second Enter without change does not re-emit a duplicate commit.
    assert_eq!(
        fb.handle_key("Enter", false, false, true, date),
        FormulaCommitAction::NoChange {
            move_row: 1,
            move_col: 0,
        }
    );

    // Formula syntax is strictly isolated LTR even in an RTL sheet, and keeps quoted Arabic-Indic digits.
    fb.on_input("=\"مَبْلَغ ١٢٣\" & SUM(A1:A3)".into());
    assert!(fb.is_formula());
    assert_eq!(fb.input_dir(true), "ltr");

    // Escape discards draft cleanly.
    assert_eq!(
        fb.handle_key("Escape", false, false, true, date),
        FormulaCommitAction::Cancel
    );
    assert_eq!(fb.draft, "مَبْلَغ ١٢٣");

    // Untrusted paste starting with '=' is neutralized unless already editing a formula.
    fb.draft.clear();
    assert_eq!(fb.sanitize_paste("=1+1"), "'=1+1");
    fb.draft = "=".into();
    assert_eq!(fb.sanitize_paste("=1+1"), "=1+1");
}

#[test]
fn accessible_grid_projection_and_bilingual_strings_meet_s01_05_spec() {
    assert!(verify_locale_key_parity().is_ok());
    let ar = LocaleStrings::load(Locale::Ar);
    assert_eq!(ar.sheet_formula_bar_label, "شريط الصيغة");
    assert!(ar.sheet_incomplete_banner.contains("لم تكتمل إعادة الحساب"));

    let patch = GridPatch {
        sheet: SheetId(1),
        rtl: true,
        protected: false,
        active: CellRef::new(1, 1, 1),
        active_row_index: 1,
        active_col_index: 1,
        active_raw: "=SUM(A1:A3)".into(),
        active_display: "42".into(),
        active_is_formula: true,
        active_state: CellValueState::Cached,
        active_stale: None,
        active_merge: Some(CellSpan {
            row_span: 2,
            col_span: 3,
        }),
        visible_row_start: 0,
        visible_row_end: 5,
        visible_col_start: 0,
        visible_col_end: 4,
        frozen_rows: 1,
        frozen_cols: 1,
        total_rows: 1_048_576,
        total_cols: 16_384,
        total_width_px: 1_048_576,
        total_height_px: 25_165_824,
        cells: vec![CellSummary {
            at: CellRef::new(1, 1, 1),
            row_index: 1,
            col_index: 1,
            display: "42".into(),
            is_formula: true,
            state: CellValueState::Cached,
            rtl: false,
            merge: Some(CellSpan {
                row_span: 2,
                col_span: 3,
            }),
        }],
        recalc: RecalcStatus {
            evaluated: 0,
            circular: 0,
            unsupported: 1,
            timed_out: false,
            incomplete: true,
            cache_only: false,
            stale: false,
        },
        can_undo: false,
        can_redo: false,
        cells_truncated: false,
        fingerprint: [2; 32],
        nav_epoch: 1,
        nav_seq: 1,
        selection: GridRange::default(),
        has_merges: false,
        stale_here: false,
    };

    let rows = project_accessible_rows(&patch);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].aria_rowindex, 2);
    let cell = &rows[0].cells[0];
    assert_eq!(cell.dom_id, cell_dom_id(1, 1));
    assert_eq!(cell.aria_colindex, 2);
    assert_eq!(cell.aria_rowspan, Some(2));
    assert_eq!(cell.aria_colspan, Some(3));
    assert!(cell.active);

    assert_ne!(
        cell_state_label(Locale::En, CellValueState::Calculated),
        cell_state_label(Locale::En, CellValueState::Cached)
    );
    assert!(announce_recalc_status(Locale::Ar, patch.recalc).contains("لم تكتمل إعادة الحساب"));
    assert!(
        announce_active_cell(Locale::En, 1, 1, "42", CellValueState::Cached, "").contains("Cached")
    );
}

#[test]
fn merged_cell_navigation_stale_patch_guard_range_aria_paste_and_ctrl_end_nav() {
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let mut grid = JadawelGridState::default();
    grid.on_summary(sample_summary(false, true, false));

    // Merged A1:C1 (row 0, col 0..=2) plus populated cells at A1, D1, F1, A5.
    let make_cell = |r: u32, c: u32, text: &str, merge: Option<CellSpan>| CellSummary {
        at: CellRef::new(1, r, c),
        row_index: r,
        col_index: c,
        display: text.into(),
        is_formula: false,
        state: CellValueState::Literal,
        rtl: false,
        merge,
    };
    let patch = GridPatch {
        sheet: SheetId(1),
        rtl: false,
        protected: false,
        active: CellRef::new(1, 0, 0),
        active_row_index: 0,
        active_col_index: 0,
        active_raw: "Merged".into(),
        active_display: "Merged".into(),
        active_is_formula: false,
        active_state: CellValueState::Literal,
        active_stale: None,
        active_merge: Some(CellSpan {
            row_span: 1,
            col_span: 3,
        }),
        visible_row_start: 0,
        visible_row_end: 10,
        visible_col_start: 0,
        visible_col_end: 10,
        frozen_rows: 0,
        frozen_cols: 0,
        total_rows: 100,
        total_cols: 26,
        total_width_px: 1664,
        total_height_px: 2400,
        cells: vec![
            make_cell(
                0,
                0,
                "Merged",
                Some(CellSpan {
                    row_span: 1,
                    col_span: 3,
                }),
            ),
            make_cell(0, 3, "D1", None),
            make_cell(0, 5, "F1", None),
            make_cell(4, 0, "A5", None),
        ],
        recalc: RecalcStatus::default(),
        can_undo: false,
        can_redo: false,
        cells_truncated: false,
        fingerprint: [3; 32],
        nav_epoch: 1,
        nav_seq: 0,
        selection: GridRange::default(),
        has_merges: false,
        stale_here: false,
    };
    assert!(grid.on_patch(patch.clone()));

    // ArrowRight from merged A1:C1 jumps directly to D1 (col 3), never trapped in A1:C1!
    assert_eq!(
        grid.handle_key("ArrowRight", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((grid.active_row, grid.active_col), (0, 3));

    // A stale patch with nav_seq == 0 MUST NOT overwrite the newer active cell D1!
    assert!(!grid.on_patch(patch.clone()));
    assert_eq!((grid.active_row, grid.active_col), (0, 3));

    // A stale patch with an older non-zero nav_seq must also be rejected.
    let mut stale = patch.clone();
    stale.nav_seq = grid.nav_seq.saturating_sub(1).max(1);
    if stale.nav_seq == grid.nav_seq {
        grid.select_cell(0, 4, false);
        stale.nav_seq = grid.nav_seq - 1;
    }
    let expected = (grid.active_row, grid.active_col);
    assert!(!grid.on_patch(stale));
    assert_eq!((grid.active_row, grid.active_col), expected);

    // Worker recovery / reset bumps nav_epoch so patches from older epochs are rejected.
    let old_epoch = grid.nav_epoch;
    grid.on_worker_restarted();
    assert_ne!(grid.nav_epoch, old_epoch);
    assert_eq!(grid.nav_seq, 0);
    let mut old_epoch_patch = patch.clone();
    old_epoch_patch.nav_epoch = old_epoch;
    old_epoch_patch.nav_seq = 0;
    assert!(!grid.on_patch(old_epoch_patch));
    let mut new_epoch_patch = patch.clone();
    new_epoch_patch.nav_epoch = grid.nav_epoch;
    new_epoch_patch.nav_seq = 0;
    assert!(grid.on_patch(new_epoch_patch));

    // Ctrl+Arrow, Ctrl+Shift+Arrow, and End+Arrow request whole-sheet FindEdge from worker.
    grid.select_cell(0, 3, false);
    let expected_seq = grid.nav_seq + 1;
    assert_eq!(
        grid.handle_key("ArrowRight", true, false, false, false, date),
        GridKeyOutcome::FindEdge {
            from_row: 0,
            from_col: 3,
            direction: GridNavDirection::Right,
            extend: false,
            nav_epoch: grid.nav_epoch,
            nav_seq: expected_seq,
        }
    );
    // Stale edge reply with wrong seq is ignored; matching edge moves active cell.
    assert!(!grid.on_edge(&GridEdge {
        sheet: SheetId(1),
        row_index: 0,
        col_index: 9,
        extend: false,
        nav_epoch: grid.nav_epoch,
        nav_seq: expected_seq - 1,
    }));
    assert!(grid.on_edge(&GridEdge {
        sheet: SheetId(1),
        row_index: 0,
        col_index: 5,
        extend: false,
        nav_epoch: grid.nav_epoch,
        nav_seq: expected_seq,
    }));
    assert_eq!((grid.active_row, grid.active_col), (0, 5));

    // Ctrl+Shift+ArrowDown extends selection using whole-sheet FindEdge.
    let shift_seq = grid.nav_seq + 1;
    assert_eq!(
        grid.handle_key("ArrowDown", true, true, false, false, date),
        GridKeyOutcome::FindEdge {
            from_row: 0,
            from_col: 5,
            direction: GridNavDirection::Down,
            extend: true,
            nav_epoch: grid.nav_epoch,
            nav_seq: shift_seq,
        }
    );
    assert!(grid.on_edge(&GridEdge {
        sheet: SheetId(1),
        row_index: 49,
        col_index: 5,
        extend: true,
        nav_epoch: grid.nav_epoch,
        nav_seq: shift_seq,
    }));
    assert_eq!(grid.selection_bounds(), (0, 5, 49, 5));

    // End then ArrowLeft emits FindEdge Left.
    grid.select_cell(0, 5, false);
    assert_eq!(
        grid.handle_key("End", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    let end_seq = grid.nav_seq + 1;
    assert_eq!(
        grid.handle_key("ArrowLeft", false, false, false, false, date),
        GridKeyOutcome::FindEdge {
            from_row: 0,
            from_col: 5,
            direction: GridNavDirection::Left,
            extend: false,
            nav_epoch: grid.nav_epoch,
            nav_seq: end_seq,
        }
    );

    // Merged-cell entry from EVERY side selects the anchor; leaving moves past the merge edge.
    let mut vmerge_grid = JadawelGridState::default();
    vmerge_grid.on_summary(sample_summary(false, true, false));
    let vmerge_patch = GridPatch {
        sheet: SheetId(1),
        rtl: false,
        protected: false,
        active: CellRef::new(1, 4, 0),
        active_row_index: 4,
        active_col_index: 0,
        active_raw: "Below".into(),
        active_display: "Below".into(),
        active_is_formula: false,
        active_state: CellValueState::Literal,
        active_stale: None,
        active_merge: None,
        visible_row_start: 0,
        visible_row_end: 10,
        visible_col_start: 0,
        visible_col_end: 10,
        frozen_rows: 0,
        frozen_cols: 0,
        total_rows: 100,
        total_cols: 26,
        total_width_px: 1664,
        total_height_px: 2400,
        cells: vec![
            make_cell(
                1,
                0,
                "MergedA2A4",
                Some(CellSpan {
                    row_span: 3,
                    col_span: 1,
                }),
            ),
            make_cell(4, 0, "Below", None),
        ],
        recalc: RecalcStatus::default(),
        can_undo: false,
        can_redo: false,
        cells_truncated: false,
        fingerprint: [4; 32],
        nav_epoch: 1,
        nav_seq: 0,
        selection: GridRange::default(),
        has_merges: false,
        stale_here: false,
    };
    assert!(vmerge_grid.on_patch(vmerge_patch));
    assert_eq!((vmerge_grid.active_row, vmerge_grid.active_col), (4, 0));

    // ArrowUp from A5 into merge A2:A4 lands on anchor A2 (row 1), NOT hidden A4 (row 3)!
    assert_eq!(
        vmerge_grid.handle_key("ArrowUp", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((vmerge_grid.active_row, vmerge_grid.active_col), (1, 0));

    // ArrowDown from anchor A2 (merge A2:A4) lands on A5 (row 4), NOT skipping A5:A6 to A7!
    assert_eq!(
        vmerge_grid.handle_key("ArrowDown", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((vmerge_grid.active_row, vmerge_grid.active_col), (4, 0));

    // Entering from the right (B4 -> ArrowLeft into hidden A4) also selects anchor A2 (1, 0)!
    vmerge_grid.select_cell(3, 1, false);
    assert_eq!(
        vmerge_grid.handle_key("ArrowLeft", false, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((vmerge_grid.active_row, vmerge_grid.active_col), (1, 0));

    // Committing an edit inside merge A2:A4 and moving down lands on A5 (row 4), not hidden A3!
    vmerge_grid.move_after_commit(1, 0);
    assert_eq!((vmerge_grid.active_row, vmerge_grid.active_col), (4, 0));

    // aria-selected marks EVERY cell in a Shift selection range.
    let rows = project_accessible_rows_with_selection(&patch, (0, 0, 4, 3));
    let selected_addrs: Vec<&str> = rows
        .iter()
        .flat_map(|r| r.cells.iter())
        .filter(|c| c.selected)
        .map(|c| c.address.as_str())
        .collect();
    assert_eq!(selected_addrs, vec!["A1", "D1", "A5"]);

    // F9 is refused on read-only / truncated workbooks.
    let mut ro = JadawelGridState::default();
    ro.on_summary(sample_summary(false, false, false));
    assert_eq!(
        ro.handle_key("F9", false, false, false, false, date),
        GridKeyOutcome::Ignored
    );

    // FormulaBarState::apply_paste neutralizes `=HYPERLINK(...)` unless explicit formula mode,
    // and set_active_cell immediately updates target cell before async patch returns.
    let mut fb = FormulaBarState::default();
    fb.set_active_cell(CellRef::new(1, 0, 1));
    assert_eq!(
        fb.apply_paste("=HYPERLINK(\"https://evil.example\")", Some(0), Some(0)),
        "'=HYPERLINK(\"https://evil.example\")"
    );
    assert_eq!(
        fb.commit(date, 1, 0),
        FormulaCommitAction::Commit {
            edit: GridEdit::SetInput {
                at: CellRef::new(1, 0, 1),
                raw: "'=HYPERLINK(\"https://evil.example\")".into(),
                date,
            },
            move_row: 1,
            move_col: 0,
        }
    );
}

/// Where the keyboard focus is in the shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Focus {
    Grid,
    Editor,
    Bar,
}

/// The shell's side of the sheet, with the worker's replies delivered by hand. Text keys
/// the shell leaves to the browser are typed into the field with the focus, as the
/// browser does, with the caret at the end.
struct Keyboard {
    grid: JadawelGridState,
    formula: FormulaBarState,
    date: CivilDate,
    merges: bool,
    focus: Focus,
    /// The workbook the worker has: what its fingerprint is made of, and whether it and the
    /// active sheet have old results.
    workbook: (u8, bool, bool),
}

impl Keyboard {
    fn at(row: u32, col: u32, merges: bool) -> Self {
        Self::on(false, row, col, merges)
    }

    fn on(rtl: bool, row: u32, col: u32, merges: bool) -> Self {
        let mut grid = JadawelGridState::default();
        grid.on_summary(sample_summary(rtl, true, false));
        grid.select_cell(row, col, false);
        let mut keyboard = Self {
            grid,
            formula: FormulaBarState::default(),
            date: CivilDate::new(2026, 6, 15).unwrap(),
            merges,
            focus: Focus::Grid,
            workbook: (3, false, false),
        };
        assert_eq!(keyboard.show("old", None), []);
        keyboard
    }

    /// Follow the focus as the shell moves it.
    fn effects(&mut self, out: Vec<SheetEffect>) -> Vec<SheetEffect> {
        for effect in &out {
            match effect {
                SheetEffect::FocusEditor => self.focus = Focus::Editor,
                SheetEffect::FocusGrid => self.focus = Focus::Grid,
                SheetEffect::FinishFirst if self.formula.inline_open => self.focus = Focus::Editor,
                SheetEffect::FinishFirst => self.focus = Focus::Bar,
                _ => {}
            }
        }
        out
    }

    fn press(&mut self, key: SheetKey) -> Vec<SheetEffect> {
        let caret = self.formula.draft.encode_utf16().count() as u32;
        let out = match self.focus {
            Focus::Grid => {
                self.grid
                    .input(&mut self.formula, SheetInput::Key(key.clone()), self.date)
            }
            Focus::Editor | Focus::Bar => {
                self.grid
                    .editor_key(&mut self.formula, &key, (caret, caret), self.date)
            }
        };
        let out = self.effects(out);
        // Nothing stopped the key: the browser acts on the field with the focus.
        let free = out.is_empty() || out == [SheetEffect::FocusEditor];
        if free && self.focus != Focus::Grid && !key.composing && !key.ctrl {
            if key.key == "Backspace" {
                let mut draft = self.formula.draft.clone();
                draft.pop();
                self.formula.on_input(draft);
            } else if key.types_text() && !matches!(key.key.as_str(), "Dead" | "Process") {
                let draft = format!("{}{}", self.formula.draft, key.key);
                self.formula.on_input(draft);
            }
        }
        out
    }

    /// Type text, one key per character.
    fn typ(&mut self, text: &str) {
        for c in text.chars() {
            let out = self.press(SheetKey::new(&c.to_string()));
            assert!(
                out.is_empty() || out == [SheetEffect::FocusEditor],
                "{c}: {out:?}"
            );
        }
    }

    /// A click, a button or a tab: something other than a key.
    fn send(&mut self, input: SheetInput) -> Vec<SheetEffect> {
        let out = self.grid.input(&mut self.formula, input, self.date);
        self.effects(out)
    }

    /// A click on the picture of the sheet.
    fn click(&mut self, x: i32, y: i32) -> Vec<SheetEffect> {
        let width = self.grid.viewport_w;
        self.send(SheetInput::Click {
            x,
            y,
            width,
            extend: false,
        })
    }

    /// The click the worker was asked about, if any.
    fn asked_click(out: &[SheetEffect]) -> Option<ClickRequest> {
        out.iter().find_map(|effect| match effect {
            SheetEffect::AskClick(ask) => Some(*ask),
            _ => None,
        })
    }

    /// The formula bar takes the focus.
    fn bar(&mut self) -> Vec<SheetEffect> {
        self.focus = Focus::Bar;
        let out = self.grid.focus_formula_bar(&mut self.formula);
        self.effects(out)
    }

    /// A jump, which must reach the worker.
    fn ask(&mut self, key: SheetKey) -> NavRequest {
        match self.press(key).as_slice() {
            [SheetEffect::Ask(ask)] => *ask,
            other => panic!("expected a jump, got {other:?}"),
        }
    }

    /// The worker answers a jump. The new cell's contents are still on their way.
    fn answer(&mut self, ask: NavRequest, row: u32, col: u32) -> Vec<SheetEffect> {
        let extend = !matches!(ask.kind, NavKind::Edge { extend: false });
        assert!(self.grid.on_edge(&GridEdge {
            sheet: ask.sheet,
            row_index: row,
            col_index: col,
            extend,
            nav_epoch: ask.nav_epoch,
            nav_seq: ask.nav_seq,
        }));
        self.formula.set_active_cell(self.grid.active_cell());
        let out = self.grid.run(&mut self.formula, self.date);
        self.effects(out)
    }

    /// The worker has made every edit sent so far.
    fn acked(&mut self) -> Vec<SheetEffect> {
        let mut out = Vec::new();
        if self.grid.set_edit_state(&mut self.formula, false, false) {
            out.push(SheetEffect::Sync);
        }
        out.extend(self.grid.run(&mut self.formula, self.date));
        self.effects(out)
    }

    /// The worker sends the viewport, with the active cell holding `raw`.
    fn show(&mut self, raw: &str, selection: Option<GridRange>) -> Vec<SheetEffect> {
        let _ = self.grid.request_view();
        self.grid.view_answered();
        let vp = self.grid.to_viewport();
        let at = self.grid.active_cell();
        self.formula.set_active_cell(at);
        let (r0, c0, r1, c1) = self.grid.selection_bounds();
        let rtl = self.grid.is_rtl();
        let (version, stale, here) = self.workbook;
        assert!(self.grid.on_patch(GridPatch {
            sheet: vp.sheet,
            rtl,
            protected: false,
            active: at,
            active_row_index: at.row.0,
            active_col_index: at.col.0,
            active_raw: raw.into(),
            active_display: raw.into(),
            active_is_formula: false,
            active_state: CellValueState::Literal,
            active_stale: None,
            active_merge: None,
            visible_row_start: 0,
            visible_row_end: 100,
            visible_col_start: 0,
            visible_col_end: 20,
            frozen_rows: 0,
            frozen_cols: 0,
            total_rows: 1_048_576,
            total_cols: 16_384,
            total_width_px: 1000,
            total_height_px: 1000,
            cells: Vec::new(),
            recalc: RecalcStatus {
                stale,
                ..RecalcStatus::default()
            },
            can_undo: true,
            can_redo: true,
            cells_truncated: false,
            fingerprint: [version; 32],
            nav_epoch: vp.nav_epoch,
            nav_seq: vp.nav_seq,
            selection: selection.unwrap_or(GridRange::spanning((r0, c0), (r1, c1))),
            has_merges: self.merges,
            stale_here: here,
        }));
        self.grid.show_contents(&mut self.formula, raw);
        let out = self.grid.run(&mut self.formula, self.date);
        self.effects(out)
    }

    fn paste(&self, row: u32, col: u32, text: &str) -> SheetEffect {
        SheetEffect::Apply(GridEdit::Paste {
            at: CellRef::new(1, row, col),
            text: text.into(),
            date: self.date,
        })
    }

    fn set(&self, row: u32, col: u32, raw: &str) -> SheetEffect {
        self.set_on(1, row, col, raw)
    }

    fn set_on(&self, sheet: u32, row: u32, col: u32, raw: &str) -> SheetEffect {
        SheetEffect::Apply(GridEdit::SetInput {
            at: CellRef::new(sheet, row, col),
            raw: raw.into(),
            date: self.date,
        })
    }

    fn fill(&self, range: (u32, u32, u32, u32)) -> SheetEffect {
        SheetEffect::Apply(GridEdit::FillRange {
            sheet: SheetId(1),
            start_row: RowId(range.0),
            start_col: ColId(range.1),
            end_row: RowId(range.2),
            end_col: ColId(range.3),
            direction: GridFillDirection::Down,
            date: self.date,
        })
    }

    fn clear(&self, row: u32, col: u32) -> SheetEffect {
        SheetEffect::Apply(GridEdit::ClearRange {
            sheet: SheetId(1),
            start_row: RowId(row),
            start_col: ColId(col),
            end_row: RowId(row),
            end_col: ColId(col),
            date: self.date,
        })
    }
}

fn key(name: &str) -> SheetKey {
    SheetKey::new(name)
}

#[test]
fn keys_wait_for_a_delayed_jump_then_run_on_the_new_cell() {
    use SheetEffect::{FocusEditor, FocusGrid, Held, Sync};
    // Ctrl+Down, 512, Enter writes the cell the jump lands on, not the one it left.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("512");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    // The view of the old cell may still arrive. It must not run the entry.
    assert_eq!(k.show("old", None), []);
    assert_eq!(k.formula.draft, "old");
    assert_eq!(k.answer(ask, 49, 0), [k.set(49, 0, "512"), Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (50, 0));
    assert!(!k.formula.inline_open);
    // Nothing is left behind: the next key acts at once.
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("", None), []);
    assert_eq!(k.press(key("ArrowDown")), [Sync]);
    assert!(!k.grid.is_waiting());

    // Ctrl+Shift+Down, Ctrl+D fills the new selection.
    let mut k = Keyboard::at(4, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown").shift());
    assert_eq!(k.press(SheetKey::ctrl("d")), [Held]);
    assert_eq!(k.answer(ask, 20, 0), []);
    assert_eq!(k.show("old", None), [k.fill((4, 0, 20, 0))]);

    // Typing that is not finished when the answer comes stays open as a draft.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("51x");
    assert_eq!(k.press(key("Backspace")), []);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("fifty", None), []);
    assert!(k.formula.inline_open && k.formula.conflict_candidate.is_none());
    assert_eq!(k.formula.draft, "51");
    assert_eq!(k.formula.active, CellRef::new(1, 49, 0));

    // F2 waits for the new cell's contents, so it edits them and not an empty draft.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    k.typ("!");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("fifty", None), [k.set(49, 0, "fifty!"), Sync]);
}

#[test]
fn held_input_replays_in_order_across_further_jumps_clicks_and_restarts() {
    use SheetEffect::{FocusGrid, Held, Sync};
    // A second jump waits for its own answer, and the keys after it wait too.
    let mut k = Keyboard::at(0, 0, false);
    let first = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(SheetKey::ctrl("ArrowRight")), [Held]);
    k.typ("7");
    assert_eq!(k.press(key("Tab")), [FocusGrid]);
    assert_eq!(k.answer(first, 49, 0), []);
    let effects = k.show("a", None);
    let [SheetEffect::Ask(second)] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    let second = *second;
    assert_eq!((second.from_row, second.from_col), (49, 0));
    assert_eq!(k.answer(second, 49, 8), [k.set(49, 8, "7"), Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (49, 9));

    // A click made while waiting comes after the keys typed before it.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("9");
    let click = SheetInput::Select {
        sheet: Some(SheetId(1)),
        row: 2,
        col: 2,
        extend: false,
    };
    assert_eq!(k.send(click), [Held]);
    assert_eq!(k.answer(ask, 49, 0), [k.set(49, 0, "9"), Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (2, 2));

    // A restarted worker is asked again, once, and the old answer no longer counts.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.grid.repeat_requests(), []);
    let lost = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("Delete")), [Held]);
    k.grid.on_worker_restarted();
    assert!(!k.grid.on_nav_failed(true, lost.nav_epoch, lost.nav_seq));
    let again = match k.grid.repeat_requests().as_slice() {
        [SheetEffect::Ask(again)] => *again,
        other => panic!("the jump is still wanted: {other:?}"),
    };
    assert_eq!(k.grid.repeat_requests(), []);
    assert_eq!((again.from_row, again.kind), (lost.from_row, lost.kind));
    assert_ne!(again.nav_epoch, lost.nav_epoch);
    assert_eq!(k.answer(again, 49, 0), [k.clear(49, 0)]);

    // Browser shortcuts are not held.
    let mut k = Keyboard::at(0, 0, false);
    k.ask(SheetKey::ctrl("ArrowDown"));
    for key in [
        SheetKey::ctrl("c"),
        SheetKey::ctrl("v"),
        SheetKey::new("F5"),
        SheetKey::new("Shift"),
        SheetKey::new("Escape"),
    ] {
        assert_eq!(k.press(key), []);
    }
}

#[test]
fn a_refused_jump_releases_the_held_keys_in_order() {
    use SheetEffect::{FocusGrid, Held, Sync};
    let mut k = Keyboard::at(4, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("ArrowRight")), [Held]);
    k.typ("8");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    // A failure of something else does not release them.
    assert!(!k.grid.on_nav_failed(false, ask.nav_epoch, ask.nav_seq));
    assert!(!k.grid.on_nav_failed(true, ask.nav_epoch, ask.nav_seq - 1));
    assert_eq!(k.grid.run(&mut k.formula, k.date), []);
    assert!(k.grid.on_nav_failed(true, ask.nav_epoch, ask.nav_seq));
    assert_eq!(
        k.grid.run(&mut k.formula, k.date),
        [Sync, k.set(4, 1, "8"), Sync]
    );
    assert_eq!((k.grid.active_row, k.grid.active_col), (5, 1));
    assert!(!k.grid.is_waiting());
}

#[test]
fn focusing_the_formula_bar_while_the_sheet_catches_up_keeps_every_entry() {
    use SheetEffect::{FinishFirst, FocusGrid, Held, ShowDraft, Sync};
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("5");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    // The bar shows a cell that is about to change: what is typed there waits for the
    // right one, and is not entered before the user has seen it whole.
    assert_eq!(k.bar(), [Held]);
    assert_eq!(k.formula.draft, "");
    k.typ("x");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert!(k.grid.has_unfinished_input(&k.formula));
    assert_eq!(k.answer(ask, 49, 0), [k.set(49, 0, "5"), Sync]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("below", None), [FinishFirst, ShowDraft]);
    assert_eq!((k.focus, k.formula.draft.as_str()), (Focus::Bar, "belowx"));
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(50, 0, "belowx"), Sync]
    );

    // In an empty cell there is nothing to see first: Enter and Tab are not lost, and what
    // is typed after them goes into the next cell.
    for (name, row, col) in [("Enter", 6, 2), ("Tab", 5, 3)] {
        let mut k = Keyboard::at(0, 0, false);
        let go = SheetInput::Select {
            sheet: None,
            row: 5,
            col: 2,
            extend: false,
        };
        assert_eq!(k.send(go), [Sync]);
        assert_eq!(k.bar(), [Held]);
        k.typ("12");
        assert_eq!(k.press(key(name)), [FocusGrid]);
        k.typ("34");
        assert_eq!(k.show("", None), [k.set(5, 2, "12"), Sync]);
        assert_eq!(
            k.press(key("Enter")),
            [FocusGrid, k.set(row, col, "34"), Sync]
        );
    }

    // The user went on before the cell turned out to hold something. The entry is kept for
    // them, nothing is overwritten, and the next one still goes into the next cell.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.bar(), [Held]);
    k.typ("x");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    k.typ("y");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert_eq!(k.answer(ask, 49, 0), []);
    let dropped = SheetEffect::Dropped(Dropped {
        entry: Some(CellRef::new(1, 49, 0)),
        save: true,
        ..Dropped::default()
    });
    assert_eq!(
        k.show("below", None),
        [dropped, Sync, k.set(50, 0, "y"), Sync]
    );
    assert_eq!(
        k.grid.refused_entry(),
        Some(&(CellRef::new(1, 49, 0), "belowx".to_string()))
    );

    // Only looking at the bar, and leaving it, changes nothing.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.bar(), [Held]);
    assert_eq!(k.press(key("Escape")), [FocusGrid, ShowDraft]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert!(!k.formula.editing);
    assert!(!k.grid.has_unfinished_input(&k.formula));
}

/// The user went to A5, clicked the formula bar and entered `x`, all before the worker said
/// what the cell holds.
fn entered_before_the_answer() -> Keyboard {
    let mut k = Keyboard::at(0, 0, false);
    let go = SheetInput::Select {
        sheet: None,
        row: 4,
        col: 0,
        extend: false,
    };
    assert_eq!(k.send(go), [SheetEffect::Sync]);
    assert_eq!(k.bar(), [SheetEffect::Held]);
    k.typ("x");
    assert_eq!(k.press(key("Enter")), [SheetEffect::FocusGrid]);
    k
}

#[test]
fn undo_redo_and_fill_after_an_entry_that_is_set_aside_do_not_run() {
    use SheetEffect::{FocusGrid, Held, Sync};
    let at = CellRef::new(1, 4, 0);
    for (name, undo, redo, fill) in [
        ("z", 1, 0, 0),
        ("y", 0, 1, 0),
        ("d", 0, 0, 1),
        ("r", 0, 0, 1),
    ] {
        let steps = Dropped {
            entry: Some(at),
            save: false,
            undo,
            redo,
            fill,
        };
        let mut k = entered_before_the_answer();
        assert_eq!(k.press(SheetKey::ctrl(name)), [Held], "{name}");
        // Undo would take back an older edit, Fill would copy "below".
        assert_eq!(
            k.show("below", None),
            [SheetEffect::Dropped(steps), Sync],
            "{name}"
        );
        assert_eq!(k.show("next", None), [], "{name}");
        assert_eq!(k.grid.refused_entry(), Some(&(at, "belowx".to_string())));
        assert_eq!(k.grid.refused_why(), Some(RefusedWhy::CellHoldsSomething));

        // The worker refuses an entry: the same.
        let mut k = Keyboard::at(4, 0, false);
        k.typ("=SUM(");
        assert_eq!(
            k.press(key("Enter")),
            [FocusGrid, k.set(4, 0, "=SUM("), Sync]
        );
        assert_eq!(k.press(SheetKey::ctrl(name)), [Held], "{name}");
        let refused = GridEdit::SetInput {
            at,
            raw: "=SUM(".into(),
            date: k.date,
        };
        assert_eq!(k.grid.on_refused(vec![refused]), steps, "{name}");
        assert_eq!(k.grid.refused_why(), Some(RefusedWhy::NotAccepted));
        assert_eq!(k.acked(), [Sync], "{name}");
        assert_eq!(k.show("next", None), [], "{name}");
    }

    // Pressed again, once the user could see what happened, Undo is made.
    let mut k = entered_before_the_answer();
    k.grid.set_focus_elsewhere(true);
    assert_eq!(k.show("below", None), [Sync]);
    assert_eq!(k.show("next", None), []);
    assert_eq!(
        k.press(SheetKey::ctrl("z")),
        [SheetEffect::Apply(GridEdit::Undo)]
    );
}

#[test]
fn a_late_answer_leaves_the_focus_where_the_user_went() {
    use SheetEffect::{FinishFirst, ShowDraft, Sync};
    let mut k = entered_before_the_answer();
    k.grid.set_focus_elsewhere(true);
    assert_eq!(k.show("below", None), [Sync]);
    assert!(!k.formula.editing);
    assert_eq!(
        k.grid.refused_entry(),
        Some(&(CellRef::new(1, 4, 0), "belowx".to_string()))
    );
    assert!(k.grid.has_unfinished_input(&k.formula));

    // On the grid, the bar opens with the whole text.
    let mut k = entered_before_the_answer();
    k.grid.set_focus_elsewhere(false);
    assert_eq!(k.show("below", None), [FinishFirst, ShowDraft]);
}

#[test]
fn an_entry_that_waits_outlives_a_restart_of_the_worker() {
    use SheetEffect::{FinishFirst, FocusGrid, ShowDraft, Sync};
    let mut k = entered_before_the_answer();
    k.grid.on_worker_restarted();
    assert!(k.grid.has_unfinished_input(&k.formula));
    assert_eq!(k.show("below", None), [FinishFirst, ShowDraft]);
    assert_eq!(k.formula.draft, "belowx");
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(4, 0, "belowx"), Sync]
    );

    let mut k = entered_before_the_answer();
    k.grid.on_worker_restarted();
    assert_eq!(k.show("", None), [k.set(4, 0, "x"), Sync]);
}

#[test]
fn two_entries_that_are_set_aside_are_both_kept_in_order() {
    use SheetEffect::{FocusEditor, FocusGrid, Held, Sync};
    let mut k = entered_before_the_answer();
    assert_eq!(k.bar(), [Held]);
    k.typ("y");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    k.grid.set_focus_elsewhere(true);
    assert_eq!(k.show("below", None), [Sync]);
    assert_eq!(k.show("more", None), [Sync]);
    assert_eq!(k.grid.refused_count(), 2);
    let first = (CellRef::new(1, 4, 0), "belowx".to_string());
    let second = (CellRef::new(1, 5, 0), "morey".to_string());
    assert_eq!(k.grid.refused_entry(), Some(&first));

    // The first is corrected, the second is still there.
    let date = k.date;
    let out = k.grid.edit_refused(&mut k.formula, date);
    assert_eq!(k.effects(out), [Sync, FocusEditor]);
    assert_eq!(k.formula.draft, "belowx");
    assert_eq!(k.grid.refused_entry(), Some(&second));
    assert_eq!(k.grid.refused_count(), 1);
    k.grid.dismiss_refused();
    assert_eq!((k.grid.refused_count(), k.grid.refused_why()), (0, None));
}

#[test]
fn looking_at_a_hidden_formula_writes_nothing() {
    // The worker gives no text for a formula that a protected sheet hides.
    let mut bar = FormulaBarState::default();
    bar.hydrate(CellRef::new(1, 0, 0), "");
    assert_eq!(bar.draft, "");
    for inline in [false, true] {
        bar.begin_edit(None, inline);
        assert!(!bar.is_changed());
        let entry = bar.finish(1, 0).unwrap();
        assert_eq!(bar.take_entry(entry), None);
        bar.begin_edit(None, inline);
        let date = CivilDate::new(2026, 6, 15).unwrap();
        assert!(matches!(
            bar.commit(date, 0, 0),
            FormulaCommitAction::NoChange { .. }
        ));
    }
}

#[test]
fn backspace_then_enter_in_the_formula_bar_before_the_contents_are_known() {
    use SheetEffect::{FinishFirst, FocusGrid, Held, ShowDraft, Sync};
    let start = || {
        let mut k = Keyboard::at(0, 0, false);
        let go = SheetInput::Select {
            sheet: None,
            row: 4,
            col: 0,
            extend: false,
        };
        assert_eq!(k.send(go), [Sync]);
        assert_eq!(k.bar(), [Held]);
        assert_eq!(k.press(key("Backspace")), [Held]);
        assert_eq!(k.press(key("Enter")), [FocusGrid]);
        k
    };
    // The user sees what is left before it is entered.
    let mut k = start();
    assert_eq!(k.show("below", None), [FinishFirst, ShowDraft]);
    assert_eq!(k.formula.draft, "belo");
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(4, 0, "belo"), Sync]
    );
    // In an empty cell nothing changes.
    let mut k = start();
    assert_eq!(k.show("", None), [Sync]);
    assert_eq!(k.grid.refused_count(), 0);
}

#[test]
fn what_was_dropped_is_said_in_both_languages() {
    let at = CellRef::new(1, 49, 0);
    for (locale, saved, one, several) in [
        (
            Locale::En,
            "Not saved",
            "Redo was not carried out",
            ": Undo (2), Fill.",
        ),
        (
            Locale::Ar,
            "لم يُحفظ",
            "لم يُنفَّذ أمر الإعادة",
            ": التراجع (2)، التعبئة.",
        ),
    ] {
        let s = LocaleStrings::load(locale);
        let steps = |undo, redo, fill| {
            let dropped = Dropped {
                entry: Some(at),
                save: true,
                undo,
                redo,
                fill,
            };
            sheet_dropped(&s, locale, dropped)
        };
        assert_eq!(steps(0, 0, 0), "");
        assert!(steps(0, 1, 0).starts_with(one), "{}", steps(0, 1, 0));
        assert!(steps(2, 0, 1).ends_with(several), "{}", steps(2, 0, 1));

        let tabs = sample_summary(false, true, false).sheets;
        for discarded in [false, true] {
            // The name of the sheet is there if there are several.
            let text = sheet_not_saved(&s, Some(at), discarded, &tabs);
            assert!(text.contains(saved) && text.contains("A50"), "{text}");
            assert!(text.contains(&tabs[0].name), "{text}");
            assert!(!text.contains('{'), "{text}");
            let text = sheet_not_saved(&s, Some(at), discarded, &tabs[..1]);
            assert!(!text.contains(&tabs[0].name), "{text}");
        }
        assert_ne!(
            sheet_not_saved(&s, Some(at), true, &tabs),
            sheet_not_saved(&s, Some(at), false, &tabs)
        );
        assert_eq!(
            sheet_not_saved(&s, None, false, &tabs),
            s.sheet_not_saved_edit
        );

        // Every cell has its name, up to a number, and its sheet if there are several.
        let cells: Vec<CellRef> = (0..22).map(|row| CellRef::new(2, row, 1)).collect();
        let text = sheet_leave_out(&s, locale, &cells[..2], &tabs);
        assert!(text.contains("B1") && text.contains("B2"), "{text}");
        assert!(text.contains("Sheet2") && !text.contains('{'), "{text}");
        assert!(!sheet_leave_out(&s, locale, &cells[..2], &tabs[1..]).contains("Sheet2"));
        let text = sheet_leave_out(&s, locale, &cells, &tabs);
        assert!(text.contains("B20") && !text.contains("B21"), "{text}");
        assert!(
            text.ends_with(&s.sheet_leave_out_more.replace("{n}", "2")),
            "{text}"
        );
    }
}

/// `x` was typed in A5 before the user could see that it holds something, and is set aside.
fn set_aside() -> Keyboard {
    let mut k = entered_before_the_answer();
    k.grid.set_focus_elsewhere(true);
    assert_eq!(k.show("below", None), [SheetEffect::Sync]);
    assert_eq!(k.show("next", None), []);
    k
}

#[test]
fn a_save_asks_before_it_leaves_out_an_entry() {
    use SheetEffect::{Held, Save, Sync};
    let at = CellRef::new(1, 4, 0);
    let save = SheetInput::Save(LocalFormat::Xlsx);
    let mut k = set_aside();
    assert_eq!(k.send(save.clone()), [Held]);
    assert_eq!(k.grid.asks_to_leave_out(), [at]);
    // No: nothing is saved, and the next save asks again.
    k.grid.do_not_save();
    assert_eq!(k.grid.asks_to_leave_out(), []);
    assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), []);
    assert_eq!(k.send(save.clone()), [Held]);
    // Yes: saved once.
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [Save(LocalFormat::Xlsx)]
    );
    assert_eq!(k.grid.asks_to_leave_out(), []);
    // They agreed to one save, not to every later one.
    assert_eq!(k.send(save.clone()), [Held]);
    assert_eq!(k.grid.asks_to_leave_out(), [at]);
    // Going back to the entry ends the question, and so does discarding it.
    let out = k.grid.edit_refused(&mut k.formula, k.date);
    assert_eq!(k.effects(out), [Sync, SheetEffect::FocusEditor]);
    assert_eq!(k.grid.asks_to_leave_out(), []);
    let mut k = set_aside();
    assert_eq!(k.send(save.clone()), [Held]);
    k.grid.dismiss_refused();
    assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), []);
    assert_eq!(k.send(save), [Save(LocalFormat::Xlsx)]);

    // A CSV file has one sheet: what is missing on another one is not left out of it.
    let mut k = set_aside();
    let other = SheetId(2);
    assert_eq!(
        k.send(SheetInput::ExportCsv(other)),
        [SheetEffect::ExportCsv(other)]
    );
    assert_eq!(k.send(SheetInput::ExportCsv(SheetId(1))), [Held]);
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [SheetEffect::ExportCsv(SheetId(1))]
    );
}

impl Keyboard {
    /// The worker says whether some results are old, in the workbook and on this sheet.
    fn stale(&mut self, here: bool, stale: bool) {
        let patch = self.grid.patch.as_mut().unwrap();
        patch.recalc.stale = stale;
        patch.stale_here = here;
        self.grid.summary.as_mut().unwrap().dirty = true;
    }

    /// The worker made the edits, which left the workbook in this state, and says so.
    fn edited(&mut self, version: u8, stale: bool) {
        self.workbook = (version, stale, stale);
        let mut summary = self.grid.summary.clone().unwrap();
        summary.dirty = true;
        summary.recalc.stale = stale;
        summary.fingerprint = [version; 32];
        self.grid.on_summary(summary);
        assert_eq!(self.acked(), [SheetEffect::Sync]);
    }

    /// The worker cannot describe the sheet.
    fn fail_view(&mut self) -> Vec<SheetEffect> {
        let _ = self.grid.request_view();
        self.grid.view_answered();
        let (epoch, seq) = (self.grid.nav_epoch, self.grid.nav_seq);
        self.grid.on_nav_failed(false, epoch, seq);
        let out = self.grid.run(&mut self.formula, self.date);
        self.effects(out)
    }

    /// An entry in the active cell that the worker has not made yet.
    fn enter(&mut self, text: &str) {
        let (row, col) = (self.grid.active_row, self.grid.active_col);
        self.typ(text);
        let set = self.set(row, col, text);
        assert_eq!(
            self.press(key("Enter")),
            [SheetEffect::FocusGrid, set, SheetEffect::Sync]
        );
    }
}

#[test]
fn a_save_asks_before_it_writes_results_that_may_be_out_of_date() {
    use SheetEffect::{ExportCsv, FocusGrid, Held, Save, Sync};
    let save = SheetInput::Save;
    for format in [LocalFormat::Xlsx, LocalFormat::Ods, LocalFormat::Csv] {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(true, true);
        assert_eq!(k.send(save(format)), [Held]);
        assert_eq!(k.grid.asks_about_stale(), Some(format));
        assert_eq!(k.grid.asks_to_leave_out(), []);
        // No: nothing is saved, nothing failed, and the next save asks again.
        k.grid.do_not_save();
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), []);
        assert_eq!(k.grid.not_saved(), None);
        assert_eq!(k.send(save(format)), [Held]);
        // Yes: saved once.
        assert_eq!(
            k.grid.agree_to_leave_out(&mut k.formula, k.date),
            [Save(format)]
        );
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.send(save(format)), [Held]);
    }

    // The bytes of an untouched file are given back as they came. Another format is a new file.
    let mut k = Keyboard::at(0, 0, false);
    k.stale(true, true);
    k.grid.summary.as_mut().unwrap().dirty = false;
    assert_eq!(k.send(save(LocalFormat::Xlsx)), [Save(LocalFormat::Xlsx)]);
    assert_eq!(k.send(save(LocalFormat::Ods)), [Held]);
    // Another question takes its place. That is no save that failed.
    assert_eq!(k.send(SheetInput::ExportCsv(SheetId(1))), [Held]);
    assert_eq!(k.grid.asks_about_stale(), Some(LocalFormat::Csv));
    assert_eq!(k.grid.not_saved(), None);

    // A CSV file has one sheet. Nobody knows here whether another one has old results.
    let mut k = Keyboard::at(0, 0, false);
    k.stale(false, true);
    let (here, other) = (SheetId(1), SheetId(2));
    assert_eq!(k.send(SheetInput::ExportCsv(here)), [ExportCsv(here)]);
    assert_eq!(k.send(SheetInput::ExportCsv(other)), [Held]);
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [ExportCsv(other)]
    );

    // Results that are only saved ones, or new, need no question.
    let mut k = Keyboard::at(0, 0, false);
    k.stale(false, false);
    assert_eq!(k.send(save(LocalFormat::Xlsx)), [Save(LocalFormat::Xlsx)]);

    // The edit before the save is what makes them old: the answer is about the sheet after it.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("5");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "5"), Sync]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("5", None), []);
    k.stale(true, true);
    assert_eq!(k.send(save(LocalFormat::Xlsx)), [Held]);
    assert!(
        k.grid.cancel_saves(),
        "a worker that stops ends the question"
    );
    assert_eq!(k.grid.asks_about_stale(), None);
}

/// The last view is from before the edit: it does not say what the sheet has now.
#[test]
fn a_csv_export_asks_when_the_view_after_an_edit_failed() {
    use SheetEffect::{ExportCsv, Held, Sync};
    let here = SheetId(1);
    for stale in [true, false] {
        let mut k = Keyboard::at(0, 0, false);
        k.enter("5");
        assert_eq!(k.send(SheetInput::ExportCsv(here)), [Held]);
        k.edited(4, stale);
        if !stale {
            assert_eq!(k.fail_view(), [ExportCsv(here)]);
            continue;
        }
        assert_eq!(k.fail_view(), []);
        assert_eq!(k.grid.asks_about_stale(), Some(LocalFormat::Csv));
        // The user is asked once about this workbook, also if the view fails again.
        assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), [Sync]);
        assert_eq!(k.fail_view(), [ExportCsv(here)]);
        assert_eq!(k.grid.asks_about_stale(), None);
    }

    // A view that arrives does say it: the old results are on another sheet.
    let mut k = Keyboard::at(0, 0, false);
    k.enter("5");
    assert_eq!(k.send(SheetInput::ExportCsv(here)), [Held]);
    k.edited(4, true);
    k.workbook.2 = false;
    assert_eq!(k.show("", None), [ExportCsv(here)]);
}

/// The user agreed to the old results they were asked about, not to those of a later edit.
#[test]
fn an_edit_after_the_question_about_old_results_asks_again() {
    use SheetEffect::{ExportCsv, Held, Save, Sync};
    let (xlsx, csv) = (LocalFormat::Xlsx, SheetId(1));
    for (input, done) in [
        (SheetInput::Save(xlsx), Save(xlsx)),
        (SheetInput::ExportCsv(csv), ExportCsv(csv)),
    ] {
        for is_view_lost in [false, true] {
            for is_made in [false, true] {
                let mut k = Keyboard::at(0, 0, false);
                k.stale(true, true);
                assert_eq!(k.send(input.clone()), [Held]);
                let before = k.grid.questions_asked();
                // One more precedent, while the question is open.
                k.enter("6");
                let answer = |k: &mut Keyboard| {
                    if is_view_lost {
                        k.fail_view()
                    } else {
                        k.show("", None)
                    }
                };
                let agree = |k: &mut Keyboard| k.grid.agree_to_leave_out(&mut k.formula, k.date);
                if is_made {
                    k.edited(4, true);
                    assert_eq!(answer(&mut k), []);
                    // After a failed view the next step asks for it again.
                    if is_view_lost {
                        assert_eq!(agree(&mut k), [Sync]);
                        assert_eq!(answer(&mut k), []);
                    } else {
                        assert_eq!(agree(&mut k), [Held]);
                    }
                } else {
                    assert_eq!(agree(&mut k), [Held]);
                    k.edited(4, true);
                    assert_eq!(answer(&mut k), []);
                }
                assert_eq!(k.grid.questions_asked(), before + 1);
                assert!(k.grid.asks_about_stale().is_some());
                // Asked about the workbook as it is now, they agree once.
                if is_view_lost {
                    assert_eq!(agree(&mut k), [Sync]);
                    assert_eq!(answer(&mut k), std::slice::from_ref(&done));
                } else {
                    assert_eq!(agree(&mut k), std::slice::from_ref(&done));
                }
                assert_eq!(k.grid.asks_about_stale(), None);
            }
        }
    }

    // Moving around changes no result, and an edit that leaves no old ones needs no answer.
    for (version, stale) in [(3, true), (4, false)] {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(true, true);
        assert_eq!(k.send(SheetInput::Save(xlsx)), [Held]);
        if stale {
            k.workbook = (version, stale, stale);
            assert_eq!(k.press(key("ArrowDown")), [SheetEffect::Sync]);
            assert_eq!(k.show("", None), []);
        } else {
            k.enter("6");
            k.edited(version, stale);
            assert_eq!(k.show("", None), []);
        }
        assert_eq!(
            k.grid.agree_to_leave_out(&mut k.formula, k.date),
            [Save(xlsx)]
        );
    }
}

/// The same save went through without a question, so the one that is open is over. Answering it
/// would save once more.
#[test]
fn a_save_that_needs_no_question_ends_the_open_one_about_the_same_file() {
    use SheetEffect::{ExportCsv, Held, Save};
    let (xlsx, here) = (LocalFormat::Xlsx, SheetId(1));
    let save = (SheetInput::Save(xlsx), Save(xlsx));
    let export = (SheetInput::ExportCsv(here), ExportCsv(here));
    for ((input, done), (other, other_done)) in [(save.clone(), export.clone()), (export, save)] {
        // The stale result is replaced by a plain value while the question is open.
        let cleared = || {
            let mut k = Keyboard::at(0, 0, false);
            k.stale(true, true);
            assert_eq!(k.send(input.clone()), [Held]);
            k.enter("6");
            k.edited(4, false);
            assert_eq!(k.show("", None), []);
            assert!(k.grid.asks_about_stale().is_some());
            k
        };
        let mut k = cleared();
        assert_eq!(k.send(input.clone()), std::slice::from_ref(&done));
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), []);
        assert_eq!(k.grid.not_saved(), None);

        // A question about another file is still one, and is answered once.
        let mut k = cleared();
        assert_eq!(k.send(other), std::slice::from_ref(&other_done));
        assert!(k.grid.asks_about_stale().is_some());
        assert_eq!(
            k.grid.agree_to_leave_out(&mut k.formula, k.date),
            std::slice::from_ref(&done)
        );
        assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), []);
    }
}

/// The answer can be in line already, behind the same save, which then needs none.
#[test]
fn an_answer_that_waits_ends_with_the_save_that_needed_none() {
    use SheetEffect::{ExportCsv, FocusGrid, Held, Save, Sync};
    let (xlsx, here, there) = (LocalFormat::Xlsx, SheetId(1), SheetId(2));
    let save = (SheetInput::Save(xlsx), Save(xlsx));
    let export = (SheetInput::ExportCsv(here), ExportCsv(here));
    let sheet = (SheetInput::ExportCsv(there), ExportCsv(there));
    let agree = |k: &mut Keyboard| k.grid.agree_to_leave_out(&mut k.formula, k.date);
    // The question is open, and the worker is busy with an edit.
    let asked = |input: &SheetInput| {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(true, true);
        assert_eq!(k.send(input.clone()), [Held]);
        k.enter("6");
        k
    };
    for (input, done) in [&save, &export] {
        let mut k = asked(input);
        assert_eq!(k.send(input.clone()), [Held]);
        assert_eq!(agree(&mut k), [Held]);
        k.edited(4, false);
        assert_eq!(k.show("", None), std::slice::from_ref(done));
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.grid.not_saved(), None);
        assert_eq!(agree(&mut k), []);
        // A later save is one of its own.
        assert_eq!(k.send(input.clone()), std::slice::from_ref(done));

        // So is one that was asked for after the answer.
        let mut k = asked(input);
        assert_eq!(agree(&mut k), [Held]);
        assert_eq!(k.send(input.clone()), [Held]);
        k.edited(4, false);
        assert_eq!(k.show("", None), [done.clone(), done.clone()]);

        // The workbook still has old results: one question, and one file.
        let mut k = asked(input);
        assert_eq!(k.send(input.clone()), [Held]);
        assert_eq!(agree(&mut k), [Held]);
        k.edited(4, true);
        assert_eq!(k.show("", None), []);
        assert_eq!(agree(&mut k), std::slice::from_ref(done));
        assert_eq!(agree(&mut k), []);
    }

    // An answer about another file, or about another sheet, is still one.
    for ((input, done), (other, other_done)) in [
        (&save, &export),
        (&export, &save),
        (&export, &sheet),
        (&sheet, &export),
    ] {
        let mut k = asked(input);
        assert_eq!(k.send(other.clone()), [Held]);
        assert_eq!(agree(&mut k), [Held]);
        k.edited(4, false);
        assert_eq!(k.show("", None), [other_done.clone(), done.clone()]);
    }

    // With another edit before the answer, it is about a file that the save did not make.
    let (input, done) = &save;
    let mut k = asked(input);
    assert_eq!(k.send(input.clone()), [Held]);
    k.typ("7");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(agree(&mut k), [Held]);
    k.edited(4, false);
    let next = k.set(1, 0, "7");
    assert_eq!(k.show("", None), [done.clone(), next, Sync]);
    k.edited(5, false);
    assert_eq!(k.show("", None), std::slice::from_ref(done));

    // The same workbook as the one they were asked about, and only the view was not there yet.
    // The save in front does not ask once more: the answer behind it is the answer to that.
    let mut k = Keyboard::at(0, 0, false);
    k.stale(true, true);
    k.workbook = (3, true, true);
    assert_eq!(k.send(input.clone()), [Held]);
    assert_eq!(k.press(key("ArrowDown")), [Sync]);
    assert_eq!(k.send(input.clone()), [Held]);
    assert_eq!(agree(&mut k), [Held]);
    assert_eq!(k.show("", None), std::slice::from_ref(done));
    assert_eq!(k.grid.asks_about_stale(), None);
    assert_eq!(agree(&mut k), []);
}

/// Fill Right in the first column does nothing. That is only known once it has run, and then the
/// answer behind it would make the same file once more.
#[test]
fn a_key_that_edits_nothing_does_not_make_an_answer_save_the_same_again() {
    use SheetEffect::{ExportCsv, Held, Save};
    let (xlsx, here, there) = (LocalFormat::Xlsx, SheetId(1), SheetId(2));
    let save = (SheetInput::Save(xlsx), Save(xlsx));
    let ods = (SheetInput::Save(LocalFormat::Ods), Save(LocalFormat::Ods));
    let export = (SheetInput::ExportCsv(here), ExportCsv(here));
    let sheet = (SheetInput::ExportCsv(there), ExportCsv(there));
    let agree = |k: &mut Keyboard| k.grid.agree_to_leave_out(&mut k.formula, k.date);
    // Asked, then an edit the worker has not made yet, a save, a key in A2, and the answer.
    let waiting = |input: &SheetInput, next: &SheetInput, name: &str| {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(true, true);
        assert_eq!(k.send(input.clone()), [Held]);
        k.enter("6");
        assert_eq!(k.send(next.clone()), [Held]);
        assert_eq!(k.press(SheetKey::ctrl(name)), [Held]);
        assert_eq!(agree(&mut k), [Held]);
        k
    };
    for (input, done) in [&save, &export] {
        let mut k = waiting(input, input, "r");
        k.edited(4, false);
        assert_eq!(k.show("", None), std::slice::from_ref(done));
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.grid.not_saved(), None);
        assert!(!k.grid.is_waiting());
        assert_eq!(agree(&mut k), []);
        assert_eq!(k.send(input.clone()), std::slice::from_ref(done));

        // A save that was asked for after the answer is one of its own.
        let mut k = waiting(input, input, "r");
        assert_eq!(k.send(input.clone()), [Held]);
        k.edited(4, false);
        assert_eq!(k.show("", None), [done.clone(), done.clone()]);

        // Fill Down in A2 does edit. So the answer is about another workbook.
        let mut k = waiting(input, input, "d");
        k.edited(4, false);
        let fill = k.fill((1, 0, 1, 0));
        assert_eq!(k.show("", None), [done.clone(), fill]);
        k.edited(5, false);
        assert_eq!(k.show("", None), std::slice::from_ref(done));
    }

    // Another format or another sheet is another file.
    for ((input, done), (other, other_done)) in [
        (&save, &ods),
        (&save, &export),
        (&export, &save),
        (&export, &sheet),
    ] {
        let mut k = waiting(input, other, "r");
        k.edited(4, false);
        assert_eq!(k.show("", None), [other_done.clone(), done.clone()]);
    }
}

/// A move between the repeated save and the answer keeps the answer waiting for one more view.
#[test]
fn a_question_does_not_come_back_while_its_answer_waits() {
    use SheetEffect::{ExportCsv, Held, Save, Sync};
    let (xlsx, here) = (LocalFormat::Xlsx, SheetId(1));
    let agree = |k: &mut Keyboard| k.grid.agree_to_leave_out(&mut k.formula, k.date);
    for (input, done) in [
        (SheetInput::Save(xlsx), Save(xlsx)),
        (SheetInput::ExportCsv(here), ExportCsv(here)),
    ] {
        let asked = || {
            let mut k = Keyboard::at(0, 0, false);
            k.stale(true, true);
            k.workbook = (3, true, true);
            assert_eq!(k.send(input.clone()), [Held]);
            k
        };
        let mut k = asked();
        let before = k.grid.questions_asked();
        assert_eq!(k.press(key("ArrowDown")), [Sync]);
        assert_eq!(k.send(input.clone()), [Held]);
        assert_eq!(k.press(key("ArrowDown")), [Held]);
        assert_eq!(agree(&mut k), [Held]);
        assert_eq!(k.show("", None), [Sync]);
        assert_eq!(k.grid.asks_about_stale(), None);
        assert_eq!(k.grid.questions_asked(), before);
        // There is nothing to confirm a second time.
        assert_eq!(agree(&mut k), []);
        assert_eq!(k.show("", None), std::slice::from_ref(&done));
        assert!(!k.grid.is_waiting());
        // The next save is asked about again.
        assert_eq!(k.send(input.clone()), [Held]);
        assert_eq!(k.grid.questions_asked(), before + 1);

        // The edit in front left other old results. They are asked about once, by the answer.
        let after_an_edit = || {
            let mut k = asked();
            k.enter("6");
            assert_eq!(k.send(input.clone()), [Held]);
            assert_eq!(k.press(key("ArrowDown")), [Held]);
            assert_eq!(agree(&mut k), [Held]);
            k
        };
        for is_yes in [true, false] {
            let mut k = after_an_edit();
            let before = k.grid.questions_asked();
            k.edited(4, true);
            assert_eq!(k.show("", None), [Sync]);
            assert_eq!(k.grid.asks_about_stale(), None);
            assert_eq!(k.show("", None), []);
            assert!(k.grid.asks_about_stale().is_some());
            assert_eq!(k.grid.questions_asked(), before + 1);
            if is_yes {
                assert_eq!(agree(&mut k), std::slice::from_ref(&done));
            } else {
                k.grid.do_not_save();
            }
            assert!(!k.grid.is_waiting());
            assert_eq!(k.show("", None), []);
        }

        // The edit in front was refused: nothing is saved without it, and that is said.
        let mut k = after_an_edit();
        let refused = GridEdit::SetInput {
            at: CellRef::new(1, 0, 0),
            raw: "6".into(),
            date: k.date,
        };
        assert!(k.grid.on_refused(vec![refused]).save);
        assert!(k.grid.not_saved().is_some());
        assert!(!k.acked().contains(&done));
        assert!(!k.show("", None).contains(&done));
        assert_eq!(k.grid.asks_about_stale(), None);

        // A stalled sheet asks at once, also while an answer waits. What the user says then is
        // what counts, and the earlier answer does not save behind it.
        for is_yes in [true, false] {
            let mut k = asked();
            assert_eq!(k.press(key("ArrowDown")), [Sync]);
            assert_eq!(agree(&mut k), [Held]);
            k.grid.set_edit_state(&mut k.formula, false, true);
            assert_eq!(k.send(input.clone()), []);
            assert!(k.grid.asks_about_stale().is_some());
            if is_yes {
                assert_eq!(agree(&mut k), std::slice::from_ref(&done));
            } else {
                k.grid.do_not_save();
            }
            k.grid.set_edit_state(&mut k.formula, false, false);
            assert_eq!(k.show("", None), []);
            assert!(!k.grid.is_waiting());
        }
    }
}

/// An untouched file is given back past the queue.
#[test]
fn giving_back_the_original_ends_the_question_about_the_same_file() {
    use SheetEffect::{ExportCsv, Held, Save, Sync};
    let (xlsx, here) = (LocalFormat::Xlsx, SheetId(1));
    let agree = |k: &mut Keyboard| k.grid.agree_to_leave_out(&mut k.formula, k.date);
    let asked = |input: SheetInput| {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(true, true);
        k.workbook = (3, true, true);
        assert_eq!(k.send(input), [Held]);
        k
    };
    let mut k = asked(SheetInput::Save(xlsx));
    k.grid.on_original_saved(xlsx);
    assert_eq!(k.grid.asks_about_stale(), None);
    assert_eq!(k.grid.not_saved(), None);
    assert_eq!(agree(&mut k), []);
    // The next save asks, and is answered.
    assert_eq!(k.send(SheetInput::Save(xlsx)), [Held]);
    assert_eq!(agree(&mut k), [Save(xlsx)]);

    // The answer waits for a view.
    let mut k = asked(SheetInput::Save(xlsx));
    assert_eq!(k.press(key("ArrowDown")), [Sync]);
    assert_eq!(agree(&mut k), [Held]);
    k.grid.on_original_saved(xlsx);
    assert_eq!(k.show("", None), []);

    // A file that was made by an earlier save says nothing about a question since then, and the
    // original is neither another format nor a CSV file of one sheet.
    let mut k = asked(SheetInput::Save(xlsx));
    k.grid.on_saved(xlsx);
    assert_eq!(agree(&mut k), [Save(xlsx)]);
    for (input, done) in [
        (SheetInput::Save(LocalFormat::Ods), Save(LocalFormat::Ods)),
        (SheetInput::ExportCsv(here), ExportCsv(here)),
    ] {
        let mut k = asked(input);
        k.grid.on_original_saved(xlsx);
        assert_eq!(agree(&mut k), [done]);
    }
}

/// The notice goes by the newest that the worker has said, also if it could not describe the
/// sheet after an edit.
#[test]
fn the_notice_about_old_results_follows_the_summary_when_the_view_failed() {
    for stale in [true, false] {
        let mut k = Keyboard::at(0, 0, false);
        k.stale(!stale, !stale);
        assert_eq!(k.grid.has_stale_results(), !stale);
        k.enter("5");
        k.edited(4, stale);
        assert_eq!(k.fail_view(), []);
        assert_eq!(k.grid.patch.as_ref().unwrap().recalc.stale, !stale);
        assert_eq!(k.grid.has_stale_results(), stale);
    }
    assert!(!JadawelGridState::default().has_stale_results());
}

#[test]
fn both_reasons_to_ask_are_in_one_question() {
    use SheetEffect::{Held, Save};
    let at = CellRef::new(1, 4, 0);
    let save = SheetInput::Save(LocalFormat::Xlsx);
    let mut k = set_aside();
    k.stale(true, true);
    assert_eq!(k.send(save.clone()), [Held]);
    assert_eq!(k.grid.asks_to_leave_out(), [at]);
    assert_eq!(k.grid.asks_about_stale(), Some(LocalFormat::Xlsx));
    // Without the entry the other one is still a question.
    k.grid.dismiss_refused();
    assert_eq!(k.grid.asks_to_leave_out(), []);
    assert_eq!(k.grid.asks_about_stale(), Some(LocalFormat::Xlsx));
    assert_eq!(k.grid.not_saved(), None);
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [Save(LocalFormat::Xlsx)]
    );

    // They agreed to leave out A5, and were not asked about the old results there are now.
    let mut k = set_aside();
    assert_eq!(k.send(save), [Held]);
    assert_eq!(k.grid.asks_about_stale(), None);
    k.stale(true, true);
    let before = k.grid.questions_asked();
    assert_eq!(k.grid.agree_to_leave_out(&mut k.formula, k.date), [Held]);
    assert_eq!(k.grid.questions_asked(), before + 1);
    assert_eq!(k.grid.asks_about_stale(), Some(LocalFormat::Xlsx));
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [Save(LocalFormat::Xlsx)]
    );
}

#[test]
fn old_results_are_explained_in_both_languages() {
    let tabs = sample_summary(false, true, false).sheets;
    let here = SheetId(1);
    let (b1, far) = (CellRef::new(1, 0, 1), CellRef::new(2, 0, 1));
    for locale in [Locale::En, Locale::Ar] {
        let s = LocaleStrings::load(locale);
        let text = |reason: StaleReason| stale_reason_text(locale, &reason, here, &tabs);
        let all = [
            text(StaleReason::Function("MYSTERY".into())),
            text(StaleReason::Name("MYSTERY".into())),
            text(StaleReason::OtherFile),
            text(StaleReason::TooLarge),
            text(StaleReason::Formula),
            text(StaleReason::Reads(b1)),
        ];
        let different: std::collections::BTreeSet<&String> = all.iter().collect();
        assert_eq!(different.len(), all.len(), "{all:?}");
        assert!(all[0].contains("MYSTERY") && all[1].contains("MYSTERY"));
        assert!(
            all[5].contains("B1") && !all[5].contains("Sheet1"),
            "{}",
            all[5]
        );
        assert!(text(StaleReason::Reads(far)).contains("Sheet2"));

        // Read out with the cell, also when it shows nothing.
        let label = cell_state_label(locale, CellValueState::Stale);
        for display in ["10", ""] {
            let said = announce_active_cell(locale, 0, 2, display, CellValueState::Stale, &all[5]);
            assert!(said.contains(label) && said.contains(&all[5]), "{said}");
        }

        // A file that is opened again says it although nothing is incomplete.
        let fresh = RecalcStatus {
            cache_only: true,
            ..RecalcStatus::default()
        };
        let stale = RecalcStatus {
            stale: true,
            ..fresh
        };
        let said = announce_recalc_status(locale, stale);
        assert!(said.starts_with(&announce_recalc_status(locale, fresh)));
        assert!(said.len() > announce_recalc_status(locale, fresh).len());
        let calculated = RecalcStatus {
            cache_only: false,
            ..stale
        };
        assert!(said.ends_with(&announce_recalc_status(locale, calculated)));

        // Only an Excel file keeps the marks. The others are named.
        assert_eq!(sheet_stale_save(&s, LocalFormat::Xlsx), s.sheet_stale_keeps);
        for (format, name) in [
            (LocalFormat::Csv, "CSV"),
            (LocalFormat::Tsv, "TSV"),
            (LocalFormat::Ods, "ODS"),
        ] {
            let text = sheet_stale_save(&s, format);
            assert!(text.contains(name) && !text.contains('{'), "{text}");
        }
    }
}

#[test]
fn save_lists_each_refused_cell_once_in_first_refusal_order() {
    let mut k = Keyboard::at(0, 0, false);
    let first = CellRef::new(1, 4, 0);
    let other = CellRef::new(2, 4, 0);
    let last = CellRef::new(1, 0, 0);
    for at in [first, other, first, last, other] {
        k.grid.on_refused(vec![GridEdit::SetInput {
            at,
            raw: "=SUM(".into(),
            date: k.date,
        }]);
    }
    assert_eq!(
        k.send(SheetInput::Save(LocalFormat::Xlsx)),
        [SheetEffect::Held]
    );
    assert_eq!(k.grid.asks_to_leave_out(), [first, other, last]);
    assert_eq!(
        k.send(SheetInput::ExportCsv(SheetId(1))),
        [SheetEffect::Held]
    );
    assert_eq!(k.grid.asks_to_leave_out(), [first, last]);
    assert_eq!(k.grid.refused_count(), 5);
}

#[test]
fn a_question_that_ends_without_an_answer_says_that_nothing_was_saved() {
    use SheetEffect::Held;
    let at = CellRef::new(1, 4, 0);
    let asked = || {
        let mut k = set_aside();
        assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
        assert_eq!(k.grid.not_saved(), None);
        k
    };
    let entry = |k: &Keyboard| k.grid.not_saved().map(|missed| missed.entry);

    // They go back to the entry, or discard it, instead of answering.
    let mut k = asked();
    k.grid.edit_refused(&mut k.formula, k.date);
    assert_eq!(entry(&k), Some(Some(at)));
    assert!(!k.grid.not_saved().unwrap().discarded);
    let mut k = asked();
    k.grid.dismiss_refused();
    assert_eq!(entry(&k), Some(Some(at)));
    assert!(k.grid.not_saved().unwrap().discarded);

    // The same save again is the same question, and it is brought to the user again. Another
    // one takes its place, and a CSV copy does not make up for the workbook.
    let mut k = asked();
    let before = (k.grid.saves_asked(), k.grid.questions_asked());
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert_eq!(
        (k.grid.saves_asked(), k.grid.questions_asked()),
        (before.0 + 1, before.1 + 1)
    );
    assert_eq!(k.grid.not_saved(), None);
    assert_eq!(k.send(SheetInput::ExportCsv(SheetId(1))), [Held]);
    assert_eq!(
        k.grid.agree_to_leave_out(&mut k.formula, k.date),
        [SheetEffect::ExportCsv(SheetId(1))]
    );
    k.grid.on_saved(LocalFormat::Csv);
    assert_eq!(entry(&k), Some(Some(at)));

    // An answer is no reason for the notice.
    let mut k = asked();
    k.grid.do_not_save();
    k.grid.dismiss_refused();
    assert_eq!(k.grid.not_saved(), None);
}

#[test]
fn an_entry_refused_after_the_user_agreed_stops_the_save_again() {
    use SheetEffect::{FocusGrid, Held, Sync};
    let mut k = set_aside();
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    let at = k.grid.active_cell();
    k.typ("=SUM(");
    let set = k.set(at.row.0, at.col.0, "=SUM(");
    assert_eq!(k.press(key("Enter")), [FocusGrid, set.clone(), Sync]);
    let out = k.grid.agree_to_leave_out(&mut k.formula, k.date);
    assert_eq!(out, [Held]);
    let SheetEffect::Apply(edit) = set else {
        panic!("an entry is an edit");
    };
    // They agreed to leave out A5 only.
    assert!(k.grid.on_refused(vec![edit]).save);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("", None), []);
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert_eq!(k.grid.asks_to_leave_out(), [CellRef::new(1, 4, 0), at]);
}

#[test]
fn a_save_the_user_agreed_to_does_not_outlive_the_worker() {
    use SheetEffect::{FocusGrid, Held, Sync};
    // A5 was set aside, the user is asked about it, and an edit is on its way.
    let asked = || {
        let mut k = set_aside();
        assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
        k.typ("7");
        assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(5, 0, "7"), Sync]);
        k
    };
    // The answer waits for the edit when the worker stops. The save is taken back, so that
    // the shell can say so, and the edit stays.
    let mut k = asked();
    let out = k.grid.agree_to_leave_out(&mut k.formula, k.date);
    assert_eq!(out, [Held]);
    k.grid.on_worker_restarted();
    assert!(k.grid.cancel_saves());
    assert!(!k.grid.cancel_saves(), "told once");
    // It does not run by itself once the edits are recovered.
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("", None), []);
    assert!(!k.grid.is_waiting());
    assert_eq!(k.grid.refused_count(), 1);

    // The worker stops while the question is open: it goes, and a late answer does nothing.
    let mut k = asked();
    assert!(k.grid.cancel_saves());
    assert_eq!(k.grid.asks_to_leave_out(), []);
    let out = k.grid.agree_to_leave_out(&mut k.formula, k.date);
    assert_eq!(out, []);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("", None), []);
}

#[test]
fn a_save_that_was_dropped_is_told_until_it_was_seen_or_made_up_for() {
    use SheetEffect::Held;
    let missed = |save: SheetInput| {
        let mut k = entered_before_the_answer();
        assert_eq!(k.send(save), [Held]);
        k.show("below", None);
        assert_eq!(
            k.grid.not_saved().map(|missed| missed.entry),
            Some(Some(CellRef::new(1, 4, 0)))
        );
        k
    };
    let mut k = missed(SheetInput::Save(LocalFormat::Xlsx));
    // Another refusal and a CSV copy do not take it away.
    k.grid.on_refused(vec![GridEdit::Undo]);
    k.grid.on_saved(LocalFormat::Csv);
    assert!(k.grid.not_saved().is_some());
    k.grid.on_saved(LocalFormat::Xlsx);
    assert_eq!(k.grid.not_saved(), None);

    let mut k = missed(SheetInput::Save(LocalFormat::Xlsx));
    k.grid.dismiss_not_saved();
    assert_eq!(k.grid.not_saved(), None);

    let mut k = missed(SheetInput::ExportCsv(SheetId(1)));
    k.grid.on_saved(LocalFormat::Csv);
    assert_eq!(k.grid.not_saved(), None);
}

#[test]
fn the_room_of_the_notice_about_saved_results_is_given_back() {
    // The view after the first edit in a file with formulas.
    let edited = || {
        let mut k = Keyboard::at(0, 0, false);
        k.grid.patch.as_mut().unwrap().recalc.cache_only = true;
        assert!(!k.grid.keeps_notice_room());
        k.typ("7");
        k.press(key("Enter"));
        k.acked();
        k.show("", None);
        assert!(k.grid.keeps_notice_room());
        // More edits and moves leave the sheet where it is.
        k.typ("8");
        k.press(key("Enter"));
        k.acked();
        k.show("", None);
        assert!(k.grid.keeps_notice_room());
        k
    };
    let ways: [fn(&mut JadawelGridState); 5] = [
        |grid| grid.scroll_by(0, 40),
        |grid| assert!(grid.select_sheet(SheetId(2))),
        |grid| assert!(grid.zoom_in()),
        |grid| grid.on_saved(LocalFormat::Xlsx),
        |grid| {
            grid.on_refused(vec![GridEdit::Undo]);
        },
    ];
    for (nr, give_back) in ways.into_iter().enumerate() {
        let mut k = edited();
        give_back(&mut k.grid);
        assert!(!k.grid.keeps_notice_room(), "{nr}");
    }

    // Without formulas there is no notice, and so no room.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("7");
    k.press(key("Enter"));
    k.acked();
    k.show("", None);
    assert!(!k.grid.keeps_notice_room());
}

#[test]
fn moves_and_clicks_that_wait_are_nothing_to_lose() {
    use SheetEffect::Held;
    // A worker that never answers.
    let waiting = || {
        let mut k = Keyboard::at(0, 0, false);
        k.ask(SheetKey::ctrl("ArrowDown"));
        assert!(!k.grid.has_unfinished_input(&k.formula));
        k
    };
    let mut k = waiting();
    assert_eq!(k.press(key("ArrowRight")), [Held]);
    assert_eq!(k.click(100, 100), [Held]);
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert!(k.grid.is_waiting());
    assert!(!k.grid.has_unfinished_input(&k.formula));
    // Everything that changes the sheet is.
    let undo = SheetKey::ctrl("z");
    for edit in [undo, SheetKey::ctrl("d"), key("Delete"), key("F9")] {
        let mut k = waiting();
        assert_eq!(k.press(edit.clone()), [Held]);
        assert!(k.grid.has_unfinished_input(&k.formula), "{edit:?}");
    }
    let mut k = waiting();
    assert_eq!(k.send(SheetInput::Paste("1\t2".into())), [Held]);
    assert!(k.grid.has_unfinished_input(&k.formula));
    let mut k = waiting();
    k.typ("7");
    assert!(k.grid.has_unfinished_input(&k.formula));
    k.press(key("Enter"));
    assert!(k.grid.has_unfinished_input(&k.formula));
}

#[test]
fn shift_arrow_then_ctrl_d_fills_whole_merged_rows() {
    // A1:B1 and A2:B2 are merged.
    let mut k = Keyboard::at(0, 0, true);
    let ask = k.ask(SheetKey::new("ArrowDown").shift());
    assert_eq!(
        (ask.kind, ask.from_row, ask.from_col, ask.direction),
        (
            NavKind::Extend {
                anchor_row: 0,
                anchor_col: 0
            },
            0,
            0,
            GridNavDirection::Down
        )
    );
    assert_eq!(k.press(SheetKey::ctrl("d")), [SheetEffect::Held]);
    assert_eq!(k.answer(ask, 1, 0), []);
    let both = GridRange::spanning((0, 0), (1, 1));
    assert_eq!(k.show("head", Some(both)), [k.fill((0, 0, 1, 1))]);
    // The fill can change the merges: the worker describes the selection again.
    assert_eq!(k.acked(), [SheetEffect::Sync]);
    assert_eq!(k.show("head", Some(both)), []);
    assert_eq!(k.grid.selection_bounds(), (0, 0, 1, 1));
    // Without merged cells the selection moves at once, as before.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(
        k.press(SheetKey::new("ArrowDown").shift()),
        [SheetEffect::Sync]
    );
    assert_eq!(k.grid.selection_bounds(), (0, 0, 1, 0));
    // With merged cells, a step from a cell the worker has not described yet waits
    // for it: that cell may be merged.
    let mut k = Keyboard::at(0, 0, true);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.answer(ask, 5, 0), []);
    assert_eq!(k.press(key("Delete")), [SheetEffect::Held]);
    assert_eq!(k.show("x", None), [k.clear(5, 0)]);
}

#[test]
fn a_typed_number_is_read_as_rust_reads_it() {
    use maktab_web::jadawel::typed_number;
    for text in [
        "0",
        "-0",
        "7",
        "150",
        "+150",
        "-25",
        "87.5",
        "33.3",
        "0.1",
        ".5",
        "5.",
        "007.250",
        "1e2",
        "1E+2",
        "125e-1",
        "1.5e3",
        "0e999",
        "123456789012345",
        "3.14159265358979",
        "399.99999",
        "112.35",
        "1e22",
        "0.001",
        "",
        ".",
        "+",
        "-",
        "e5",
        "1e",
        "1e+",
        "--1",
        "1 0",
        "1_0",
        "1,5",
        "12a",
        "0x10",
        "1.2.3",
        "1e2.5",
        "٥",
        "%",
    ] {
        assert_eq!(typed_number(text), text.parse::<f64>().ok(), "{text:?}");
    }
    // Neither is a number that a view can have. The caller refuses what is not finite.
    assert_eq!(typed_number("inf"), None);
    assert_eq!(typed_number("NaN"), None);
    assert_eq!(typed_number("1e999"), Some(f64::INFINITY));
    assert_eq!(typed_number("1e-999"), Some(0.0));
}

#[test]
fn a_refused_fill_names_the_merged_cells_in_both_languages() {
    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    for (strings, words) in [(&en, "merged cells"), (&ar, "الخلايا المدمجة")] {
        let shown = sheet_edit_refusal(strings, WebErrorCode::MergeSize, None);
        assert!(shown.contains(words), "{shown}");
        assert_ne!(shown, strings.save_failed);
        assert_eq!(
            sheet_edit_refusal(strings, WebErrorCode::Permission, None),
            strings.sheet_protected_edit_refused
        );
        assert_eq!(
            sheet_edit_refusal(strings, WebErrorCode::Trap, None),
            strings.save_failed
        );
    }
}

#[test]
fn specific_refusals_take_priority_over_generic_range_messages() {
    use maktab_protocol::web::sheet::SheetRange;
    let at = CellRef::new(1, 1, 2);
    let date = CivilDate::new(2026, 6, 15).unwrap();
    let moving = GridEdit::MoveRange {
        source: SheetRange {
            sheet: SheetId(1),
            range: GridRange::spanning((0, 0), (0, 0)),
        },
        at,
        before: [3; 32],
        date,
    };
    let paste = GridEdit::Paste {
        at,
        text: "50".into(),
        date,
    };
    let table = GridEdit::CreateTable {
        source: SheetRange {
            sheet: at.sheet,
            range: GridRange::spanning((0, 0), (1, 2)),
        },
        header_row: true,
        before: [3; 32],
        date,
    };
    for (locale, change, select, unchanged) in [
        (
            Locale::En,
            "Change that formula",
            "all of its results",
            "Nothing was changed",
        ),
        (Locale::Ar, "غيّر تلك الصيغة", "وكل نتائجها", "لم يتغيّر شيء"),
    ] {
        let s = LocaleStrings::load(locale);
        let message = |code, edit| sheet_edit_refusal(&s, code, Some(edit));
        let (merge, headers) = match locale {
            Locale::En => ("split a merged cell", "filter headers"),
            Locale::Ar => ("تقسيم خلية مدمجة", "عناوين الجدول أو التصفية"),
        };
        assert!(message(WebErrorCode::MergeSize, &moving).contains(merge));
        assert!(message(WebErrorCode::MoveHeader, &moving).contains(headers));
        assert_eq!(
            message(WebErrorCode::MergeSize, &paste),
            s.sheet_paste_refused
        );
        assert_eq!(
            message(WebErrorCode::Permission, &moving),
            s.sheet_clipboard_failed
        );
        assert!(message(WebErrorCode::MoveResults, &moving).contains(select));
        assert_eq!(message(WebErrorCode::Limit, &table), s.sheet_table_limit);
        assert_eq!(
            message(WebErrorCode::Unsupported, &table),
            s.sheet_table_refused
        );
        assert_eq!(
            message(WebErrorCode::Permission, &table),
            s.sheet_protected_edit_refused
        );
        for (code, reason) in [
            (WebErrorCode::TableHeader, &s.sheet_table_unsafe_header),
            (WebErrorCode::TableHidden, &s.sheet_table_hidden),
            (WebErrorCode::InputSpill, &s.sheet_table_spill),
            (WebErrorCode::ResultsUnclear, &s.sheet_results_unclear),
        ] {
            assert_eq!(&message(code, &table), reason);
        }
        for edit in [&moving, &paste] {
            assert!(message(WebErrorCode::InputSpill, edit).contains(change));
            assert!(message(WebErrorCode::ResultsUnclear, edit).contains(unchanged));
        }
        assert_eq!(
            message(WebErrorCode::Limit, &moving),
            s.sheet_clipboard_failed
        );
        assert_eq!(message(WebErrorCode::Limit, &paste), s.sheet_paste_refused);
    }
}

#[test]
fn a_refused_save_says_why_and_that_the_file_is_unchanged() {
    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    for (strings, words) in [(&en, "original file is unchanged"), (&ar, "لم يتغير")] {
        for code in [WebErrorCode::Limit, WebErrorCode::Unsupported] {
            let shown = sheet_save_refusal(strings, code);
            assert!(shown.contains(words), "{shown}");
        }
        for (code, shown) in [
            (WebErrorCode::UnsafeExport, &strings.sheet_export_refused),
            (WebErrorCode::Trap, &strings.save_failed),
        ] {
            assert_eq!(&sheet_save_refusal(strings, code), shown);
        }
    }
}

#[test]
fn text_keys_open_the_cell_editor_and_go_into_it() {
    use SheetEffect::{FocusEditor, FocusGrid, Sync};
    // The first key opens the editor and goes into it, with every key after it.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("5")), [FocusEditor]);
    k.typ("13");
    assert_eq!(k.press(key("Backspace")), []);
    // Should the focus slip back to the grid, the next key still goes on in the same draft.
    k.focus = Focus::Grid;
    assert_eq!(k.press(key("2")), [FocusEditor]);
    assert_eq!(k.formula.draft, "512");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "512"), Sync]);

    // The same after a jump: the draft belongs to the cell the jump lands on.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("5");
    assert_eq!(k.answer(ask, 49, 0), []);
    k.typ("12");
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(49, 0, "512"), Sync]
    );

    // A click while the editor is open enters the draft, in the cell it was typed for.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("7");
    let click = SheetInput::Select {
        sheet: Some(SheetId(1)),
        row: 3,
        col: 2,
        extend: false,
    };
    assert_eq!(k.send(click), [k.set(0, 0, "7"), Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (3, 2));

    // Typing and then erasing it all clears the cell, as in Excel.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("a");
    assert_eq!(k.press(key("Backspace")), []);
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, ""), Sync]);
    // Opening the editor and leaving it unchanged changes nothing.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    assert_eq!(k.formula.draft, "old");
    assert_eq!(k.press(key("Enter")), [FocusGrid, Sync]);
    // The worker's view does not close an open editor, or change what is in it.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("new");
    assert_eq!(k.show("other", None), []);
    assert!(k.formula.inline_open);
    assert_eq!(k.formula.draft, "new");
}

#[test]
fn every_way_of_typing_opens_the_editor_and_keeps_all_of_it() {
    use SheetEffect::{FocusEditor, FocusGrid, Sync};
    let typing = [
        SheetKey::new("لا"),
        SheetKey::new("Dead"),
        SheetKey::new("Process"),
        SheetKey::new(" "),
        // AltGr: the shell does not count it as Ctrl+Alt.
        SheetKey::new("€"),
        // Option on a Mac.
        SheetKey {
            key: "å".into(),
            alt: true,
            ..SheetKey::default()
        },
        // Option on a Mac, also for an ASCII character such as `@` on a German layout.
        SheetKey {
            key: "@".into(),
            alt: true,
            option_types: true,
            ..SheetKey::default()
        },
        SheetKey {
            key: "Unidentified".into(),
            composing: true,
            ..SheetKey::default()
        },
    ];
    for k in typing {
        assert!(k.types_text(), "{k:?}");
    }
    let not_typing = [
        SheetKey::ctrl("v"),
        SheetKey::new("ArrowUp"),
        SheetKey::new("Enter"),
        SheetKey::new("F2"),
        SheetKey::new("Tab"),
        SheetKey::new("Unidentified"),
        SheetKey {
            key: "f".into(),
            alt: true,
            ..SheetKey::default()
        },
    ];
    for k in not_typing {
        assert!(!k.types_text(), "{k:?}");
    }

    // سلام with the two-letter لا key: none of it is lost.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("س");
    assert_eq!(k.press(key("لا")), []);
    k.typ("م");
    assert_eq!(k.formula.draft, "سلام");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "سلام"), Sync]);

    // The لا key first, while a jump waits.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("لا")), [FocusEditor]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(49, 0, "لا"), Sync]);

    // A locked cell takes no typing, but the first key while a jump waits is for the cell
    // the jump lands on: the worker says whether that one is locked.
    let mut k = Keyboard::at(0, 0, false);
    k.grid.patch.as_mut().unwrap().protected = true;
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("x")), [FocusEditor]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(49, 0, "x"), Sync]);

    // An accent key opens the editor; the browser composes the letter there. Enter
    // does nothing until the letter is done.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("Dead")), [FocusEditor]);
    k.formula.on_composition_start();
    let composing = SheetKey {
        key: "Enter".into(),
        composing: true,
        ..SheetKey::default()
    };
    assert_eq!(k.press(composing), []);
    k.formula.on_composition_end("é".into());
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "é"), Sync]);

    // AltGr and Option characters, on the grid and in the editor.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("@")), [FocusEditor]);
    let option = SheetKey {
        key: "å".into(),
        alt: true,
        ..SheetKey::default()
    };
    assert_eq!(k.press(option), []);
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "@å"), Sync]);
}

#[test]
fn copied_cells_pasted_on_the_grid_fill_a_block_as_in_excel() {
    use SheetEffect::Sync;
    assert!(!is_cell_block("one cell\n"));
    assert!(!is_cell_block("one cell"));
    assert!(is_cell_block("a\tb"));
    assert!(is_cell_block("a\nb\n"));
    assert_eq!(
        paste_rows("a\tb\r\n=1\t\"two\nlines\"\n"),
        [vec!["a", "b"], vec!["=1", "two\nlines"]]
    );
    assert_eq!(paste_rows("\"x\ty"), [vec!["\"x", "y"]]);
    assert_eq!(paste_rows("a\t\nb"), [vec!["a", ""], vec!["b"]]);

    let mut k = Keyboard::at(1, 1, false);
    let text = "a\tb\n=1\t\n";
    let out = k.send(SheetInput::Paste(text.into()));
    assert_eq!(out, [k.paste(1, 1, text), Sync]);
    assert_eq!(k.grid.selection_bounds(), (1, 1, 2, 2));
    assert_eq!((k.grid.active_row, k.grid.active_col), (1, 1));

    // An open entry gets its own step before the block.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("x");
    let out = k.send(SheetInput::Paste("1\n2".into()));
    assert_eq!(out, [k.set(0, 0, "x"), k.paste(0, 0, "1\n2"), Sync]);

    // The destination is resolved after navigation, including in an RTL sheet.
    let mut k = Keyboard::on(true, 0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.send(SheetInput::Paste(text.into())), [SheetEffect::Held]);
    assert_eq!(k.answer(ask, 7, 0), [k.paste(7, 0, text), Sync]);
    assert_eq!(k.grid.selection_bounds(), (7, 0, 8, 1));
}

#[test]
fn pasted_text_goes_into_the_draft_as_plain_text() {
    use SheetEffect::{FocusEditor, FocusGrid, Sync};
    // Typed, then pasted, then entered: all of it.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("a");
    k.formula.apply_paste("=b\nc", Some(1), Some(1));
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(0, 0, "a=b c"), Sync]
    );

    // Ctrl+V on the grid is left to the browser, which then pastes there: the editor opens
    // with the text, which is never a formula of its own.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(SheetKey::ctrl("v")), []);
    let out = k.grid.start_typing(&mut k.formula);
    assert_eq!(k.effects(out), [FocusEditor]);
    k.formula.apply_paste("=1+1", None, None);
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(0, 0, "'=1+1"), Sync]
    );

    // A paste while a jump waits goes to the cell the jump lands on.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    let out = k.grid.start_typing(&mut k.formula);
    k.effects(out);
    k.formula.apply_paste("pasted", None, None);
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 7, 0), [k.set(7, 0, "pasted"), Sync]);
}

#[test]
fn a_click_takes_its_turn_in_the_view_the_steps_before_it_leave() {
    use SheetEffect::{FocusGrid, Held, Sync};
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    // The user clicks the picture while a jump waits, then types. The worker is not asked
    // about the click yet: the jump decides the view it lands in.
    assert_eq!(k.click(30, 40), [Held]);
    k.typ("x");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    // The shell shows the cell the jump landed on and asks for its view.
    assert_eq!(k.answer(ask, 49, 0), []);
    // The view after the jump arrives: now the click is asked about, in that view.
    let out = k.show("", None);
    let click = Keyboard::asked_click(&out).expect("the click is asked about in turn");
    assert_eq!(out, [SheetEffect::AskClick(click)]);
    assert_eq!(
        (click.viewport.sheet, click.viewport.active_row.0),
        (SheetId(1), 49)
    );
    // Nothing runs before its answer.
    assert_eq!(k.grid.run(&mut k.formula, k.date), []);
    k.grid.on_click_answer(click.id, Some((40, 3)));
    assert_eq!(
        k.grid.run(&mut k.formula, k.date),
        [Sync, k.set(40, 3, "x"), Sync]
    );
    assert_eq!((k.grid.active_row, k.grid.active_col), (41, 3));

    // A click after a sheet change lands on the new sheet.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.send(SheetInput::Sheet(SheetId(2))), [Sync]);
    assert_eq!(k.click(30, 40), [Held]);
    let out = k.show("", None);
    let click = Keyboard::asked_click(&out).expect("asked once the new sheet is shown");
    assert_eq!(click.viewport.sheet, SheetId(2));

    // A click waits for edits before it: they can change the picture.
    let mut k = Keyboard::at(0, 0, false);
    k.typ("5");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "5"), Sync]);
    assert_eq!(k.click(5, 5), [Held]);
    assert_eq!(k.acked(), [Sync]);
    let out = k.show("", None);
    assert!(Keyboard::asked_click(&out).is_some());

    // A click the worker cannot place is dropped, and what came after it goes on.
    let mut k = Keyboard::at(0, 0, false);
    let out = k.click(5, 5);
    let click = Keyboard::asked_click(&out).expect("a known view is asked about at once");
    assert_eq!(k.press(key("ArrowDown")), [Held]);
    k.grid.on_click_answer(click.id, None);
    assert_eq!(k.grid.run(&mut k.formula, k.date), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (1, 0));

    // A restarted worker is asked about the click again, once the view is known again.
    let mut k = Keyboard::at(0, 0, false);
    let out = k.click(5, 5);
    let click = Keyboard::asked_click(&out).unwrap();
    // The click waits for an answer: if none comes, the shell asks again.
    assert!(k.grid.is_asking());
    k.grid.on_worker_restarted();
    assert!(!k.grid.is_asking());
    assert_eq!(k.grid.repeat_requests(), []);
    let out = k.show("", None);
    let again = Keyboard::asked_click(&out).expect("asked again");
    assert_eq!(again.id, click.id);
    assert_eq!(k.grid.run(&mut k.formula, k.date), []);
    k.grid.on_click_answer(click.id, Some((2, 1)));
    assert_eq!(k.grid.run(&mut k.formula, k.date), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (2, 1));
}

#[test]
fn a_click_is_as_far_from_the_start_of_the_sheet_in_a_window_of_another_size() {
    for (rtl, narrow, wide) in [(false, 150, 150), (true, 610, 950)] {
        let click = |width: u32| SheetInput::Click {
            x: if rtl { width as i32 - 150 } else { 150 },
            y: 120,
            width,
            extend: false,
        };
        let place = |out: &[SheetEffect]| {
            let ask = Keyboard::asked_click(out).expect("the worker is asked");
            (ask.viewport.width_px, ask.x, ask.y)
        };

        // The page has its new width already, and the sheet still counts with the old one.
        for (known, now, x) in [(1100, 760, wide), (760, 1100, narrow)] {
            let mut k = Keyboard::on(rtl, 0, 0, false);
            assert!(k.grid.set_viewport_size(known, 400));
            assert_eq!(place(&k.send(click(now))), (known, x, 120), "rtl {rtl}");

            // A worker that was started again is asked about the same place.
            assert!(k.grid.set_viewport_size(now, 400));
            k.grid.on_worker_restarted();
            let x = if now == 760 { narrow } else { wide };
            assert_eq!(place(&k.show("", None)), (now, x, 120), "rtl {rtl}");
        }

        // The width changes while the click waits for a jump.
        let mut k = Keyboard::on(rtl, 0, 0, false);
        assert!(k.grid.set_viewport_size(1100, 400));
        let ask = k.ask(SheetKey::ctrl("ArrowDown"));
        assert_eq!(k.send(click(1100)), [SheetEffect::Held]);
        assert!(k.grid.set_viewport_size(760, 400));
        assert_eq!(k.answer(ask, 49, 0), []);
        assert_eq!(place(&k.show("", None)), (760, narrow, 120), "rtl {rtl}");
    }
}

#[test]
fn save_and_export_wait_for_everything_typed_before_them() {
    use SheetEffect::{FocusGrid, Held, Sync};
    let mut k = Keyboard::at(0, 0, false);
    k.typ("5");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "5"), Sync]);
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("5", None), [SheetEffect::Save(LocalFormat::Xlsx)]);

    // Behind a jump, with a draft still open: the draft is entered first.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("7");
    assert_eq!(k.send(SheetInput::ExportCsv(SheetId(1))), [Held]);
    assert!(!k.formula.editing);
    assert_eq!(k.answer(ask, 49, 0), [k.set(49, 0, "7")]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("7", None), [SheetEffect::ExportCsv(SheetId(1))]);

    // While earlier edits wait for the user's choice, saving is refused at once, and the
    // shell says so.
    let mut k = Keyboard::at(0, 0, false);
    assert!(!k.grid.set_edit_state(&mut k.formula, false, true));
    assert_eq!(
        k.send(SheetInput::Save(LocalFormat::Xlsx)),
        [SheetEffect::Save(LocalFormat::Xlsx)]
    );

    // A save in line when the worker is lost is taken back, so that the shell can say so,
    // and the edits before it stay.
    let mut k = Keyboard::at(0, 0, false);
    assert!(!k.grid.cancel_saves());
    k.typ("5");
    assert_eq!(k.press(key("Enter")), [FocusGrid, k.set(0, 0, "5"), Sync]);
    assert_eq!(k.send(SheetInput::Save(LocalFormat::Xlsx)), [Held]);
    assert!(k.grid.cancel_saves());
    assert!(!k.grid.cancel_saves(), "told once");
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("5", None), []);
}

#[test]
fn entries_wait_for_what_the_cell_holds_after_earlier_edits() {
    use SheetEffect::{FinishFirst, FocusEditor, FocusGrid, Held, ShowDraft, Sync};
    // Delete, then F2, !, Enter: the cell was cleared, so it holds "!" and not "old!".
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("Delete")), [k.clear(0, 0)]);
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    k.typ("!");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("", None), [k.set(0, 0, "!"), Sync]);

    // Backspace in F2 before the contents are here takes characters off their end. A
    // mark on an Arabic letter goes by itself.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    assert_eq!(k.press(key("Backspace")), [Held]);
    assert_eq!(k.press(key("Backspace")), [Held]);
    k.typ("X");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("fifty", None), [k.set(49, 0, "fifX"), Sync]);
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    assert_eq!(k.press(key("Backspace")), [Held]);
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("كتبَ", None), [k.set(49, 0, "كتب"), Sync]);

    // A key that needs the text that is not there yet keeps the draft open until it is,
    // and the user goes on from there.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.press(key("F2")), [FocusEditor]);
    assert_eq!(k.press(key("ArrowLeft")), [Held]);
    k.typ("y");
    assert_eq!(k.press(key("Enter")), [FinishFirst]);
    assert_eq!(k.press(key("ArrowUp")), [Held]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("ab", None), [ShowDraft]);
    assert_eq!(k.formula.draft, "aby");
    assert_eq!(
        k.press(key("Enter")),
        [FocusGrid, k.set(49, 0, "aby"), Sync]
    );
}

#[test]
fn nothing_typed_is_dropped_when_the_queue_is_full_or_the_worker_waits() {
    use SheetEffect::{Busy, FocusGrid, Held, Sync};
    let mut k = Keyboard::at(0, 0, false);
    k.ask(SheetKey::ctrl("ArrowDown"));
    for _ in 0..MAX_QUEUED_STEPS {
        assert_eq!(k.press(key("ArrowDown")), [Held]);
    }
    // Refused, and the user is told; the draft stays open.
    assert_eq!(k.press(key("ArrowDown")), [Busy]);
    k.typ("x");
    assert_eq!(k.press(key("Enter")), [Busy]);
    assert!(k.formula.editing);
    assert_eq!(k.formula.draft, "x");
    assert!(k.grid.has_unfinished_input(&k.formula));

    // Entries wait while earlier edits wait for the user's choice.
    let mut k = Keyboard::at(0, 0, false);
    assert!(!k.grid.set_edit_state(&mut k.formula, false, true));
    k.typ("7");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert!(k.grid.has_unfinished_input(&k.formula));
    assert!(!k.grid.set_edit_state(&mut k.formula, false, false));
    assert_eq!(k.grid.run(&mut k.formula, k.date), [k.set(0, 0, "7"), Sync]);
}

#[test]
fn a_refused_entry_is_kept_and_the_edits_after_it_are_sent_again() {
    use SheetEffect::{FocusEditor, Sync};
    let mut k = Keyboard::at(0, 0, false);
    let date = k.date;
    k.grid.on_refused(vec![
        GridEdit::SetInput {
            at: CellRef::new(1, 0, 0),
            raw: "=SUM(".into(),
            date,
        },
        GridEdit::SetInput {
            at: CellRef::new(1, 1, 0),
            raw: "x".into(),
            date,
        },
    ]);
    assert_eq!(
        k.grid.refused_entry(),
        Some(&(CellRef::new(1, 0, 0), "=SUM(".to_string()))
    );
    assert!(k.grid.has_unfinished_input(&k.formula));
    assert_eq!(k.grid.run(&mut k.formula, date), [k.set(1, 0, "x")]);
    assert_eq!(k.press(key("ArrowRight")), [Sync]);
    // The user goes back to it, with the text in the editor.
    let out = k.grid.edit_refused(&mut k.formula, date);
    assert_eq!(k.effects(out), [Sync, FocusEditor]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, 0));
    assert_eq!(k.formula.draft, "=SUM(");
    assert!(k.formula.inline_open);
    assert_eq!(k.grid.refused_entry(), None);
}

#[test]
fn a_view_is_asked_for_once_and_only_when_the_edits_are_in_it() {
    let mut k = Keyboard::at(0, 0, false);
    // Nothing is asked while an edit is on its way. Its end asks.
    assert_eq!(k.press(key("Delete")), [k.clear(0, 0)]);
    assert_eq!(k.grid.request_view(), None);
    assert!(!k.grid.is_asking());
    assert_eq!(k.acked(), [SheetEffect::Sync]);
    let asked = k.grid.request_view().expect("the view after the edit");
    // The same view again needs no second answer. Another one does.
    assert_eq!(k.grid.request_view(), None);
    assert!(!k.grid.view_answered());
    assert_eq!(k.grid.request_view(), Some(asked));
    assert!(k.grid.set_viewport_size(700, 500));
    assert_eq!(k.grid.request_view(), None);
    assert!(k.grid.view_answered());

    // Edits that wait for the user's choice do not hide where the user goes.
    assert_eq!(k.press(key("Delete")), [k.clear(0, 0)]);
    assert!(!k.grid.set_edit_state(&mut k.formula, true, true));
    assert!(k.grid.request_view().is_some());
}

#[test]
fn moving_past_bottom_then_ctrl_home_before_patch_lands_resets_scroll_y() {
    let mut g = JadawelGridState::default();
    let mut patch = GridPatch {
        sheet: SheetId(1),
        rtl: false,
        protected: false,
        active: CellRef::new(1, 0, 0),
        active_row_index: 0,
        active_col_index: 0,
        active_raw: String::new(),
        active_display: String::new(),
        active_is_formula: false,
        active_state: CellValueState::Literal,
        active_stale: None,
        active_merge: None,
        visible_row_start: 0,
        visible_row_end: 5,
        visible_col_start: 0,
        visible_col_end: 6,
        frozen_rows: 0,
        frozen_cols: 0,
        total_rows: 100,
        total_cols: 26,
        total_width_px: 1664,
        total_height_px: 2400,
        cells: Vec::new(),
        recalc: RecalcStatus::default(),
        can_undo: false,
        can_redo: false,
        cells_truncated: false,
        fingerprint: [0; 32],
        nav_epoch: g.nav_epoch,
        nav_seq: g.nav_seq,
        selection: GridRange {
            start_row: 0,
            start_col: 0,
            end_row: 0,
            end_col: 0,
        },
        has_merges: false,
        stale_here: false,
    };
    assert!(g.on_patch(patch.clone()));
    // Move to row 6 (past visible_row_end = 5): scroll_y advances to 24.
    g.select_cell(6, 3, false);
    assert_eq!(g.scroll_y, 24);
    // Immediately jump back to A1 (Ctrl+Home) before the worker patch arrives:
    // scroll_y must return to 0 instead of staying at 24 against the stale patch.
    g.select_cell(0, 0, false);
    assert_eq!(g.scroll_y, 0);
    // Confirm the same behavior horizontally.
    g.select_cell(0, 8, false);
    assert_eq!(g.scroll_x, 128);
    g.select_cell(0, 0, false);
    assert_eq!(g.scroll_x, 0);
    patch.nav_seq = g.nav_seq;
    assert!(g.on_patch(patch.clone()));

    // P2-5: Two interleaved wheel requests share `nav_seq`. Delivering the first patch
    // while the larger second scroll is still pending must NOT clear `scroll_dirty`, so
    // an immediate Ctrl+Home resets scroll offsets back to 0.
    let date = CivilDate::new(2026, 6, 15).unwrap();
    g.scroll_by(0, 12);
    let vp1 = g.request_view().expect("first wheel sync sent");
    assert_eq!(vp1.scroll_y, 12);
    g.scroll_by(0, 2400);
    assert_eq!(g.scroll_y, 2412);
    assert!(g.request_view().is_none(), "second wheel coalesced");
    assert!(g.view_answered(), "coalesced follow-up pending");
    patch.nav_seq = vp1.nav_seq;
    patch.visible_row_start = 0;
    patch.visible_row_end = 5;
    assert!(g.on_patch(patch.clone()));
    let vp2 = g.request_view().expect("coalesced wheel sync sent");
    assert_eq!(vp2.scroll_y, 2412);
    assert_eq!(
        g.handle_key("Home", true, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((g.active_row, g.active_col), (0, 0));
    assert_eq!(g.scroll_y, 0);

    // Same interleaved wheel + Ctrl+Home check horizontally.
    let _ = g.view_answered();
    patch.nav_seq = g.nav_seq;
    assert!(g.on_patch(patch.clone()));
    g.scroll_by(12, 0);
    let hvp1 = g.request_view().expect("first horizontal wheel sync sent");
    assert_eq!(hvp1.scroll_x, 12);
    g.scroll_by(2400, 0);
    assert_eq!(g.scroll_x, 2412);
    assert!(g.request_view().is_none());
    assert!(g.view_answered());
    patch.nav_seq = hvp1.nav_seq;
    patch.visible_col_start = 0;
    patch.visible_col_end = 6;
    assert!(g.on_patch(patch));
    let _ = g.request_view().expect("coalesced horizontal sync sent");
    assert_eq!(
        g.handle_key("Home", true, false, false, false, date),
        GridKeyOutcome::ViewportChanged
    );
    assert_eq!((g.active_row, g.active_col), (0, 0));
    assert_eq!(g.scroll_x, 0);
}

#[test]
fn typing_previous_cell_value_behind_pending_click_or_jump_is_not_discarded() {
    use SheetEffect::{FocusGrid, Sync};

    // P1-2 (delayed click): Start on A1 containing "old". Click another cell (slow worker),
    // type "old", and press Enter before the hit-test reply arrives.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.show("old", None), []);
    assert!(k.formula.loaded);
    assert_eq!(k.formula.committed_raw, "old");

    let out = k.click(140, 48);
    let click = Keyboard::asked_click(&out).expect("click hit-test dispatched");
    k.typ("old");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    // Hit-test resolves to B1 (0, 1): "old" must be committed to B1, not discarded!
    k.grid.on_click_answer(click.id, Some((0, 1)));
    assert_eq!(
        k.grid.run(&mut k.formula, k.date),
        [Sync, k.set(0, 1, "old"), Sync]
    );
    assert_eq!((k.grid.active_row, k.grid.active_col), (1, 1));

    // P1-2 (delayed Ctrl+Arrow jump): Start on A1 containing "old". Press Ctrl+ArrowDown,
    // type "old", and press Enter before the jump reply lands.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.show("old", None), []);
    assert!(k.formula.loaded);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("old");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), [k.set(49, 0, "old"), Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (50, 0));

    // No-op optimization still works once settled on the actual destination cell.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.show("old", None), []);
    k.typ("old");
    assert_eq!(k.press(key("Enter")), [FocusGrid, Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (1, 0));

    // On a merged sheet where the entry waits until the destination cell is hydrated,
    // typing "old" skips committing ONLY if the destination cell itself holds "old".
    let mut k = Keyboard::at(0, 0, true);
    assert_eq!(k.show("old", None), []);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("old");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("other", None), [k.set(49, 0, "old"), Sync]);

    let mut k = Keyboard::at(0, 0, true);
    assert_eq!(k.show("old", None), []);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    k.typ("old");
    assert_eq!(k.press(key("Enter")), [FocusGrid]);
    assert_eq!(k.answer(ask, 49, 0), []);
    assert_eq!(k.show("old", None), [Sync]);
}

#[test]
fn synchronous_edit_refusal_reconciles_state_and_cancels_waiting_export() {
    use SheetEffect::Sync;

    // P2-3: Paste >192 KiB into an otherwise settled editor and click XLSX export directly.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.show("", None), []);
    let oversized = "x".repeat(MAX_COMMAND_TEXT_BYTES + 1);
    let _ = k.grid.start_typing(&mut k.formula);
    k.formula.apply_paste(&oversized, None, None);

    let out = k.send(SheetInput::Save(LocalFormat::Xlsx));
    let [SheetEffect::Apply(ref edit)] = out.as_slice() else {
        panic!("expected Apply effect before Save, got {out:?}");
    };

    // Drive supervisor to Ready so limit enforcement (not Stage::Booting) rejects synchronously.
    let session = [7u8; 16];
    let base_pack = PackRef {
        schema: 1,
        id: PackId::Base,
        version: 1,
        br_len: 0,
        raw_len: 0,
        br_sha256: [1; 32],
        raw_sha256: [2; 32],
    };
    let mut sup = WorkerSupervisor::new(
        WebEngine::Jadawel,
        "/assets/worker.js".into(),
        vec![base_pack],
        session,
        true,
    );
    let _ = sup.start(DocSource::Blank { rtl: false });
    let _ = sup.booted(1);
    let ready_bytes = Envelope {
        v: PROTOCOL_VERSION,
        session,
        generation: 1,
        request: 1,
        rev: 0,
        view: 0,
        body: Reply::Ready(Caps {
            engine: WebEngine::Jadawel,
            release: engine_release(WebEngine::Jadawel, release_tag(WEB_RELEASE)),
            pixel: PixelMode::Bitmap,
            frame_credits: 2,
            max_surface_px: 4_000_000,
        }),
    }
    .encode()
    .unwrap();
    let _ = sup.reply(1, &ready_bytes, Arrived::None);
    let _ = sup.pack_loaded(PackId::Base, std::rc::Rc::from(&[][..]));
    let installed_bytes = Envelope {
        v: PROTOCOL_VERSION,
        session,
        generation: 1,
        request: 2,
        rev: 0,
        view: 0,
        body: Reply::Installed(PackId::Base),
    }
    .encode()
    .unwrap();
    let _ = sup.reply(1, &installed_bytes, Arrived::None);
    let opened_bytes = Envelope {
        v: PROTOCOL_VERSION,
        session,
        generation: 1,
        request: 3,
        rev: 0,
        view: 0,
        body: Reply::Opened(Meta {
            format: LocalFormat::Xlsx,
            blocks: 1,
            editable: true,
            rtl: false,
            across: [0; 4],
            fingerprint: [1; 32],
        }),
    }
    .encode()
    .unwrap();
    let _ = sup.reply(1, &opened_bytes, Arrived::None);
    assert_eq!(sup.stage(), Stage::Ready);
    assert_eq!(
        sup.edit(Command::Grid(edit.clone())),
        Err(WebErrorCode::Limit)
    );
    assert!(sup.is_idle());

    // Reconcile exactly as `run_sheet_effects` does on synchronous refusal.
    assert!(
        k.grid.on_refused(vec![edit.clone()]).save,
        "waiting Save(Xlsx) must be cancelled rather than left stranded"
    );
    k.grid.set_edit_room(sup.edit_room());
    let pending = !sup.is_idle();
    let stalled = !sup.accepts_edits();
    assert!(
        k.grid.set_edit_state(&mut k.formula, pending, stalled),
        "reconciling pending=false must clear edits_pending and request viewport sync"
    );
    assert_eq!(k.grid.run(&mut k.formula, k.date), []);
    assert_eq!(
        k.grid.refused_entry(),
        Some(&(CellRef::new(1, 0, 0), oversized))
    );

    // Once the fresh viewport patch lands, the sheet settles and a new Save succeeds immediately.
    assert_eq!(k.show("", None), []);
    assert!(k.grid.is_settled());
    k.grid.dismiss_refused();
    assert_eq!(
        k.send(SheetInput::Save(LocalFormat::Xlsx)),
        [SheetEffect::Save(LocalFormat::Xlsx)]
    );
    let _ = Sync;
}

#[test]
fn tab_at_sheet_boundaries_exits_grid_without_trapping_focus() {
    use SheetEffect::Sync;

    // P2-4: At A1 (col 0), Shift+Tab is not consumed so the browser moves focus out of the grid.
    let mut k = Keyboard::at(0, 0, false);
    assert_eq!(k.press(key("Tab").shift()), []);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, 0));

    // Normal Tab moves A1 -> B1, and Shift+Tab from B1 moves back to A1.
    assert_eq!(k.press(key("Tab")), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, 1));
    assert_eq!(k.press(key("Tab").shift()), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, 0));
    assert_eq!(k.press(key("Tab").shift()), []);

    // At the last column, Tab is not consumed so the browser moves focus forward out of the grid.
    let last_col = k.grid.max_cols() - 1;
    let mut k = Keyboard::at(0, last_col, false);
    assert_eq!(k.press(key("Tab")), []);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, last_col));
    assert_eq!(k.press(key("Tab").shift()), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (0, last_col - 1));
}

#[test]
fn viewport_resize_and_locale_debug_behave_cleanly() {
    // P2-6: Viewport resize helper ignores tiny (<64px) or unchanged dimensions and updates viewport.
    let mut g = JadawelGridState::default();
    assert!(!g.set_viewport_size(0, 0));
    assert!(!g.set_viewport_size(800, 480));
    assert!(g.set_viewport_size(1280, 720));
    assert!(!g.set_viewport_size(1280, 720));
    let vp = g.to_viewport();
    assert_eq!((vp.width_px, vp.height_px), (1280, 720));

    // P1-1: Manual Debug impl on LocaleStrings preserves standard Debug struct output.
    let en = LocaleStrings::load(Locale::En);
    let dbg = format!("{en:?}");
    assert!(dbg.starts_with("LocaleStrings {"));
    assert!(dbg.contains("brand:"));
    assert!(dbg.contains("sheet_grid_label:"));
}

#[test]
fn a_large_paste_waits_for_one_slot_and_unanswered_requests_are_retried() {
    use SheetEffect::Sync;

    // Seventy cells exceed the old queue batch of 64 edits.
    let mut k = Keyboard::at(0, 0, false);
    let block: String = (0..10)
        .map(|r| {
            (0..7)
                .map(|c| format!("v{r}_{c}"))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n");
    k.grid.set_edit_room(0);
    assert_eq!(
        k.send(SheetInput::Paste(block.clone())),
        [SheetEffect::Held]
    );
    assert!(k.grid.is_waiting());
    k.grid.set_edit_room(1);
    assert_eq!(
        k.grid.run(&mut k.formula, k.date),
        [k.paste(0, 0, &block), Sync]
    );
    assert_eq!(k.grid.selection_bounds(), (0, 0, 9, 6));
    assert_eq!(
        k.send(SheetInput::Save(LocalFormat::Xlsx)),
        [SheetEffect::Held]
    );
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("v0_0", None), [SheetEffect::Save(LocalFormat::Xlsx)]);

    // P3: Unanswered jump + click requests are forgotten and cleanly re-asked after timeout.
    let mut k = Keyboard::at(0, 0, false);
    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.click(40, 40), [SheetEffect::Held]);
    assert!(k.grid.is_asking());
    k.grid.forget_requests();
    assert!(!k.grid.is_asking());
    let repeated = k.grid.repeat_requests();
    assert_eq!(repeated, [SheetEffect::Ask(ask)]);
    assert!(k.grid.is_asking());
    assert_eq!(k.answer(ask, 25, 0), []);
    let out = k.show("", None);
    let click = Keyboard::asked_click(&out).expect("click re-asked after jump completes");
    k.grid.on_click_answer(click.id, Some((25, 2)));
    assert_eq!(k.grid.run(&mut k.formula, k.date), [Sync]);
    assert_eq!((k.grid.active_row, k.grid.active_col), (25, 2));
}

#[test]
fn a_paste_that_does_not_fit_never_sends_a_prefix() {
    for (row, col, text) in [
        (0, 0, format!("ok\t{}", "x".repeat(MAX_COMMAND_TEXT_BYTES))),
        (1_048_575, 0, "first\nsecond".into()),
        (0, 16_383, "first\tsecond".into()),
        (0, 0, "\n".repeat(100_001)),
    ] {
        let mut k = Keyboard::at(row, col, false);
        assert_eq!(k.send(SheetInput::Paste(text)), [SheetEffect::PasteRefused]);
        assert_eq!(k.grid.selection_bounds(), (row, col, row, col));
        assert!(!k.grid.has_unfinished_input(&k.formula));
    }
}

#[test]
fn a_refused_paste_cancels_dependent_work_and_resends_later_typing_once() {
    let mut k = Keyboard::at(0, 0, false);
    let out = k.send(SheetInput::Paste("a\tb".into()));
    let SheetEffect::Apply(paste) = &out[0] else {
        panic!()
    };
    assert_eq!(k.press(SheetKey::ctrl("z")), [SheetEffect::Held]);
    assert_eq!(k.press(SheetKey::ctrl("d")), [SheetEffect::Held]);
    assert_eq!(
        k.send(SheetInput::Save(LocalFormat::Xlsx)),
        [SheetEffect::Held]
    );
    let later = GridEdit::SetInput {
        at: CellRef::new(1, 2, 3),
        raw: "later".into(),
        date: k.date,
    };
    let dropped = k.grid.on_refused(vec![paste.clone(), later]);
    assert_eq!((dropped.undo, dropped.fill, dropped.save), (1, 1, true));
    assert_eq!(k.grid.refused_count(), 0);
    assert_eq!(k.acked(), [SheetEffect::Sync, k.set(2, 3, "later")]);
    assert_eq!(k.acked(), [SheetEffect::Sync]);
    assert!(k.show("old", None).is_empty());
    assert!(k.grid.not_saved().is_some());
}

#[test]
fn jadawel_surface_geometry_clamps_dpr_and_scales_uniformly_under_surface_cap() {
    let max_px = u64::from(maktab_web::compositor::MAX_SURFACE_PX);

    // DPR 4 on a viewport within MAX_SURFACE_PX clamps cleanly to renderer ceiling (3.0).
    let (w, h, dpr) = maktab_web::jadawel::jadawel_surface_geometry(600, 400, 4.0, max_px);
    assert_eq!((w, h), (1800, 1200));
    assert!((dpr - 3.0).abs() < 1e-6);
    assert!(((f64::from(w) / dpr) - 600.0).abs() < 1.0);
    assert!(((f64::from(h) / dpr) - 400.0).abs() < 1.0);

    // DPR 4 on 800x600 hits MAX_SURFACE_PX (4,194,304) and scales both axes uniformly.
    let (w1, h1, dpr1) = maktab_web::jadawel::jadawel_surface_geometry(800, 600, 4.0, max_px);
    assert!(u64::from(w1) * u64::from(h1) <= max_px);
    assert!(dpr1 < 3.0 && dpr1 > 2.9);
    assert!(((f64::from(w1) / dpr1) - 800.0).abs() <= 1.0);
    assert!(((f64::from(h1) / dpr1) - 600.0).abs() <= 1.0);
    assert!(((f64::from(w1) / f64::from(h1)) - (800.0 / 600.0)).abs() < 0.005);

    // Oversized surface scales BOTH axes uniformly (never halving height alone).
    let (w2, h2, dpr2) = maktab_web::jadawel::jadawel_surface_geometry(3000, 2000, 3.0, max_px);
    assert!(u64::from(w2) * u64::from(h2) <= max_px);
    assert!(((f64::from(w2) / dpr2) - 3000.0).abs() <= 2.0);
    assert!(((f64::from(h2) / dpr2) - 2000.0).abs() <= 2.0);
    let aspect_css = 3000.0 / 2000.0;
    let aspect_px = f64::from(w2) / f64::from(h2);
    assert!((aspect_css - aspect_px).abs() < 0.01);
}

#[test]
fn clipboard_reads_wait_for_edits_and_navigation_and_cancel_on_refusal() {
    use SheetEffect::{Copy, Held, Sync};
    let mut k = Keyboard::at(0, 0, false);
    k.send(SheetInput::Paste("a\tb".into()));
    assert_eq!(k.send(SheetInput::Copy(1)), [Held]);
    assert_eq!(k.acked(), [Sync]);
    assert_eq!(k.show("a", None), [Copy(1)]);
    let source = k.grid.clipboard_source().unwrap();
    assert_eq!(source.range, GridRange::spanning((0, 0), (0, 1)));

    let ask = k.ask(SheetKey::ctrl("ArrowDown"));
    assert_eq!(k.send(SheetInput::Copy(2)), [Held]);
    assert!(k.grid.clipboard_source().is_none());
    assert!(k.answer(ask, 7, 0).is_empty());
    assert_eq!(k.show("", None), [Copy(2)]);
    assert_eq!(k.grid.clipboard_source().unwrap().range.start_row, 7);

    assert!(k.grid.move_cut(source, [0; 32], k.date).is_empty());
    let out = k.grid.move_cut(source, [3; 32], k.date);
    let [SheetEffect::Apply(edit @ GridEdit::MoveRange { .. }), Sync] = out.as_slice() else {
        panic!("expected a single move")
    };
    assert!(k.grid.move_cut(source, [3; 32], k.date).is_empty());
    assert_eq!(k.send(SheetInput::Copy(3)), [Held]);
    k.grid.on_refused(vec![edit.clone()]);
    assert_eq!(k.acked(), [Sync]);
    assert!(k.show("", None).is_empty());
    assert!(!k.grid.is_waiting());
}

#[test]
fn a_table_confirmation_is_bound_to_the_displayed_worker_selection() {
    let mut k = Keyboard::at(4, 3, false);
    k.grid.select_cell(1, 2, true);
    assert!(k.grid.table_selection(&k.formula).is_none());
    k.show("", None);
    let selected = k.grid.table_selection(&k.formula).unwrap();
    assert_eq!(selected.source.range, GridRange::spanning((1, 2), (4, 3)));
    k.grid.select_cell(0, 0, false);
    k.show("", None);
    assert_eq!(
        k.grid.create_table(&mut k.formula, selected, true, k.date),
        [SheetEffect::TableRefused]
    );
    let single = k.grid.table_selection(&k.formula).unwrap();
    assert_eq!(
        k.grid.create_table(&mut k.formula, single, true, k.date),
        [SheetEffect::TableRefused]
    );
    assert_eq!(
        k.grid.create_table(&mut k.formula, single, false, k.date),
        [
            SheetEffect::Apply(GridEdit::CreateTable {
                source: single.source,
                header_row: false,
                before: [3; 32],
                date: k.date,
            }),
            SheetEffect::Sync,
        ]
    );
    assert!(k.grid.table_selection(&k.formula).is_none());
    assert_eq!(k.press(SheetKey::ctrl("z")), [SheetEffect::Held]);
    k.grid.on_worker_restarted();
    assert!(!k.grid.is_waiting());
    k.grid.set_edit_state(&mut k.formula, false, false);
    k.show("", None);
    assert_eq!(
        k.grid.create_table(&mut k.formula, single, false, k.date),
        [SheetEffect::TableRefused]
    );
}

#[test]
fn a_stopped_worker_discards_the_undo_queued_behind_a_lost_move() {
    use maktab_web::supervisor::EngineStatus;
    let mut k = Keyboard::at(0, 0, false);
    k.send(SheetInput::Paste("prior\tb".into()));
    k.acked();
    k.show("prior", None);
    let source = k.grid.clipboard_source().unwrap();
    k.grid.select_cell(5, 0, false);
    k.show("", None);
    let effects = k.grid.move_cut(source, [3; 32], k.date);
    assert!(matches!(
        effects.first(),
        Some(SheetEffect::Apply(GridEdit::MoveRange { .. }))
    ));
    assert_eq!(k.press(SheetKey::ctrl("z")), [SheetEffect::Held]);

    // Follow the host's ordering: status notification, empty edit queue, then Retry.
    let stopped = EngineStatus::Stopped(WebErrorCode::Trap);
    if stopped.invalidates_sheet() {
        k.grid.on_worker_restarted();
    }
    k.grid.set_edit_state(&mut k.formula, false, true);
    assert!(!k.grid.moving());
    assert!(!k.grid.is_waiting());
    k.grid.on_worker_restarted();
    k.grid.set_edit_state(&mut k.formula, false, false);
    assert!(k.show("", None).is_empty());
    // Only a fresh Undo may reach the earlier acknowledged edit.
    assert!(k
        .press(SheetKey::ctrl("z"))
        .contains(&SheetEffect::Apply(GridEdit::Undo)));
}

#[test]
fn a_later_selection_or_expired_clipboard_gesture_cancels_a_waiting_read() {
    for expired in [false, true] {
        let mut k = Keyboard::at(0, 0, false);
        let ask = k.ask(SheetKey::ctrl("ArrowDown"));
        assert_eq!(k.send(SheetInput::Copy(4)), [SheetEffect::Held]);
        if expired {
            k.grid.cancel_copy(4);
        } else {
            k.press(SheetKey::new("ArrowDown"));
        }
        let mut out = k.answer(ask, 7, 0);
        out.extend(k.show("", None));
        assert!(!out.contains(&SheetEffect::Copy(4)));
    }
}
