//! S01-05 web shell unit tests for Jadawel grid keyboard nav, RTL visual arrows,
//! formula bar bidi isolation, Arabic-Indic numeric controls, IME single commit,
//! paste sanitization, ARIA grid projection and bilingual strings.

use maktab_protocol::web::sheet::{
    CellRef, CellSpan, CellSummary, CellValueState, CivilDate, ColId, GridEdit, GridPatch,
    RecalcStatus, RowId, SheetId, SheetTabSummary, WorkbookSummary,
};
use maktab_protocol::web::LocalFormat;
use maktab_web::jadawel::formula_bar::{FormulaBarState, FormulaCommitAction};
use maktab_web::jadawel::grid::{GridKeyOutcome, JadawelGridState};
use maktab_web::jadawel::semantics::{
    announce_active_cell, announce_recalc_status, cell_dom_id, cell_state_label,
    project_accessible_rows,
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

    // Ctrl+D emits FillRange from top row to bottom of selection.
    assert_eq!(
        grid.handle_key("d", true, false, false, false, date),
        GridKeyOutcome::ApplyEdit(GridEdit::FillRange {
            sheet: SheetId(1),
            src_row: RowId(0),
            src_col: ColId(1),
            dst_start_row: RowId(0),
            dst_start_col: ColId(1),
            dst_end_row: RowId(1),
            dst_end_col: ColId(1),
            date,
        })
    );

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
