//! S01-05 web shell unit tests for Jadawel grid keyboard nav, RTL visual arrows,
//! formula bar bidi isolation, Arabic-Indic numeric controls, IME single commit,
//! paste sanitization, ARIA grid projection and bilingual strings.

use maktab_protocol::web::sheet::{
    CellRef, CellSpan, CellSummary, CellValueState, CivilDate, ColId, GridEdge, GridEdit,
    GridFillDirection, GridNavDirection, GridPatch, RecalcStatus, RowId, SheetId, SheetTabSummary,
    WorkbookSummary,
};
use maktab_protocol::web::LocalFormat;
use maktab_web::jadawel::formula_bar::{FormulaBarState, FormulaCommitAction};
use maktab_web::jadawel::grid::{GridKeyOutcome, JadawelGridState};
use maktab_web::jadawel::semantics::{
    announce_active_cell, announce_recalc_status, cell_dom_id, cell_state_label,
    project_accessible_rows, project_accessible_rows_with_selection,
};
use maktab_web::jadawel::{
    a1_address, normalize_numeric_control, normalize_rtl_scroll, parse_a1_jump,
};
use maktab_web::locale::{verify_locale_key_parity, Locale, LocaleStrings};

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
        },
        can_undo: false,
        can_redo: false,
        cells_truncated: false,
        fingerprint: [2; 32],
        nav_epoch: 1,
        nav_seq: 1,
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
        announce_active_cell(Locale::En, 1, 1, "42", CellValueState::Cached).contains("Cached")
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
