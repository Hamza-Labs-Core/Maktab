//! What PivotTables leave in the log: never a heading, a value or a sheet.
//! The only test in its binary: see `support/panel_log.rs`.
#![cfg(all(feature = "jadawel", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
#[path = "support/panel_log.rs"]
mod panel_log;
mod support;

use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use maktab_protocol::web::sheet::{CellRef, CivilDate, SheetId};
use maktab_protocol::web::studio::{
    GridArea, PivotFilter, PivotLayout, StudioAsk, StudioEdit, Summary,
};
use maktab_protocol::web::{LocalFormat, WebEngine};
use maktab_wasm::jadawel::JadawelSession;
use panel::Worker;
use panel_log::{count, logged, step_ms};
use support::base_pack;

const SECRETS: [&str; 5] = [
    "SECRET_SHEET_51",
    "SECRET_HEADING_52",
    "SECRET_VALUE_53",
    "سر المبيعات",
    "2026-12-31",
];

fn workbook() -> Vec<u8> {
    let mut sheet = Sheet::new("SECRET_SHEET_51");
    let cells = [
        ((0, 0), CellValue::text("SECRET_HEADING_52")),
        ((0, 1), CellValue::text("سر المبيعات")),
        ((1, 0), CellValue::text("SECRET_VALUE_53")),
        ((1, 1), CellValue::Number(7.0)),
    ];
    for ((row, col), value) in cells {
        let cell = Cell {
            value,
            ..Default::default()
        };
        sheet.set_cell(row, col, cell);
    }
    let mut book = Workbook::new("Book", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    write_xlsx(&book).expect("a workbook")
}

#[test]
fn a_pivot_table_is_logged_without_its_cells() {
    let bytes = workbook();
    let events = logged("jadawel", &SECRETS, || {
        let mut worker = Worker::new(WebEngine::Jadawel, JadawelSession::new(), &base_pack())
            .open(LocalFormat::Xlsx, &bytes);
        worker.dispatcher.set_clock(step_ms);
        let source = GridArea {
            sheet: SheetId(1),
            start_row: 0,
            start_col: 0,
            end_row: 1,
            end_col: 1,
        };
        worker.ask(StudioAsk::Pivot(source)).expect("the fields");
        let create = |field| StudioEdit::PivotCreate {
            source,
            at: CellRef::new(1, 0, 4),
            layout: PivotLayout {
                rows: vec![field],
                columns: Vec::new(),
                filters: vec![PivotFilter {
                    field: 0,
                    keep: vec!["SECRET_VALUE_53".into()],
                }],
                values: vec![(1, Summary::Sum)],
            },
            rtl: true,
            date: CivilDate {
                year: 2026,
                month: 12,
                day: 31,
            },
        };
        worker.edit(create(0)).expect("a table");
        assert!(worker.edit(create(9)).is_err());
    });
    assert_eq!(count(&events, "studio.ask", "ok"), 1);
    assert_eq!(count(&events, "studio.edit", "ok"), 1);
    assert_eq!(count(&events, "studio.edit", "failed"), 1);
}
