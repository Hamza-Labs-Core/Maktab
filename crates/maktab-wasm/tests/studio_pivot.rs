//! PivotTables in the Jadawel worker (`--features jadawel`).
#![cfg(all(feature = "jadawel", not(target_arch = "wasm32")))]

#[path = "support/panel.rs"]
mod panel;
mod support;

use jadawel_core::model::{Cell, CellValue, Sheet, SourceFormat, Workbook};
use jadawel_core::write::write_xlsx;
use jadawel_core::{EditSession, SecurityLimits};
use maktab_protocol::web::frame::Command;
use maktab_protocol::web::sheet::{CellRef, CivilDate, GridEdit};
use maktab_protocol::web::studio::{
    GridArea, PivotFilter, PivotLayout, PivotView, StudioAsk, StudioEdit, StudioView, Summary,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_wasm::jadawel::JadawelSession;
use panel::Worker;
use support::base_pack;

type Grid = Worker<JadawelSession>;

const REGION: u8 = 1;
const SALES: u8 = 2;
const COST: u8 = 3;

/// Four columns with their headings in the first row.
fn sales() -> Vec<u8> {
    let mut sheet = Sheet::new("Sales");
    let mut put = |row: u32, col: u32, value: CellValue| {
        let cell = Cell {
            value,
            ..Default::default()
        };
        sheet.set_cell(row, col, cell);
    };
    for (col, name) in (0..).zip(["Month", "Region", "Sales", "Cost"]) {
        put(0, col, CellValue::text(name));
    }
    let rows = [
        ("Jan", "East side", 30.0, 10.0),
        ("Jan", "الرياض", 10.0, 2.0),
        ("Feb", "East side", 60.0, 20.0),
    ];
    for (row, (month, region, sales, cost)) in (1..).zip(rows) {
        put(row, 0, CellValue::text(month));
        put(row, 1, CellValue::text(region));
        put(row, 2, CellValue::Number(sales));
        put(row, 3, CellValue::Number(cost));
    }
    let mut book = Workbook::new("Sales", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    write_xlsx(&book).expect("a workbook")
}

fn worker(bytes: &[u8]) -> Grid {
    Worker::new(WebEngine::Jadawel, JadawelSession::new(), &base_pack())
        .open(LocalFormat::Xlsx, bytes)
}

const fn day() -> CivilDate {
    CivilDate {
        year: 2026,
        month: 12,
        day: 31,
    }
}

fn area(at: CellRef) -> GridArea {
    GridArea {
        sheet: at.sheet,
        start_row: at.row.0,
        start_col: at.col.0,
        end_row: at.row.0,
        end_col: at.col.0,
    }
}

fn view(worker: &mut Grid, row: u32, col: u32) -> PivotView {
    match worker.ask(StudioAsk::Pivot(area(CellRef::new(1, row, col)))) {
        Ok(StudioView::Pivot(view)) => view,
        other => panic!("no fields: {other:?}"),
    }
}

fn by_region() -> PivotLayout {
    PivotLayout {
        rows: vec![REGION],
        columns: Vec::new(),
        filters: Vec::new(),
        values: vec![(SALES, Summary::Sum)],
    }
}

fn create(from: &PivotView, layout: PivotLayout) -> StudioEdit {
    StudioEdit::PivotCreate {
        source: from.source,
        at: from.at,
        layout,
        rtl: false,
        date: day(),
    }
}

/// The numbers right of the source, as another program reads them.
fn numbers(worker: &mut Grid, from_col: u32) -> Vec<f64> {
    let bytes = worker.export(LocalFormat::Xlsx);
    let limits = SecurityLimits::default();
    let book = EditSession::open(&bytes, Some("sales.xlsx"), &limits).expect("a workbook");
    let sheet = &book.workbook().sheets[0];
    let mut found = Vec::new();
    for row in 0..30 {
        for col in from_col..from_col + 12 {
            if let Some(CellValue::Number(number)) =
                sheet.get_cell(row, col).map(|cell| cell.value.clone())
            {
                found.push(number);
            }
        }
    }
    found
}

fn undo(worker: &mut Grid) {
    worker
        .apply(Command::Grid(GridEdit::Undo))
        .expect("a step back");
}

#[test]
fn one_cell_finds_the_table_around_it() {
    let mut worker = worker(&sales());
    let found = view(&mut worker, 2, 1);
    let source = &found.source;
    assert_eq!((source.start_row, source.start_col), (0, 0));
    assert_eq!((source.end_row, source.end_col), (3, 3));
    assert!(found.ready && found.layout.is_none());
    let names: Vec<&str> = found.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Month", "Region", "Sales", "Cost"]);
    assert_eq!(
        found.fields[usize::from(REGION)].values,
        ["East side", "الرياض"]
    );
    assert_eq!((found.at.row.0, found.at.col.0), (0, 5));

    assert!(!view(&mut worker, 20, 20).ready, "nothing is there");
}

#[test]
fn a_pivot_table_is_made_changed_and_taken_back() {
    let bytes = sales();
    let mut worker = worker(&bytes);
    let found = view(&mut worker, 0, 0);
    let place = found.at.col.0;
    worker.edit(create(&found, by_region())).expect("a table");
    let sums = numbers(&mut worker, place);
    for sum in [90.0, 10.0] {
        assert!(sums.contains(&sum), "{sums:?}");
    }

    // The panel knows it by any of its cells.
    let made = view(&mut worker, 2, place);
    assert_eq!(made.layout, Some(by_region()));
    assert_eq!(made.source, found.source);

    let layout = PivotLayout {
        filters: vec![PivotFilter {
            field: REGION,
            keep: vec!["East side".into()],
        }],
        values: vec![(COST, Summary::Max), (COST, Summary::Average)],
        ..by_region()
    };
    let change = StudioEdit::PivotChange {
        at: CellRef::new(1, 2, place),
        layout: layout.clone(),
        rtl: false,
        date: day(),
    };
    worker.edit(change).expect("another layout");
    assert_eq!(view(&mut worker, 2, place).layout, Some(layout));
    let costs = numbers(&mut worker, place);
    assert!(costs.contains(&20.0) && costs.contains(&15.0), "{costs:?}");
    assert!(!costs.contains(&2.0), "{costs:?}");

    let mut replayed = worker.is_replayed_by(self::worker(&bytes));
    assert_eq!(numbers(&mut replayed, place), costs);

    undo(&mut worker);
    assert_eq!(numbers(&mut worker, place), sums);
    undo(&mut worker);
    assert!(numbers(&mut worker, place).is_empty());
    worker
        .apply(Command::Grid(GridEdit::Redo { date: Some(day()) }))
        .expect("a step on");
    assert_eq!(numbers(&mut worker, place), sums);
}

#[test]
fn a_pivot_table_reads_its_source_again() {
    let mut worker = worker(&sales());
    let found = view(&mut worker, 0, 0);
    let place = found.at.col.0;
    worker.edit(create(&found, by_region())).expect("a table");
    let input = GridEdit::SetInput {
        at: CellRef::new(1, 1, 2),
        raw: "130".into(),
        date: day(),
    };
    worker.apply(Command::Grid(input)).expect("a number");
    let refresh = StudioEdit::PivotRefresh {
        at: CellRef::new(1, 2, place),
        rtl: false,
        date: day(),
    };
    worker.edit(refresh).expect("read again");
    let sums = numbers(&mut worker, place);
    assert!(sums.contains(&190.0) && !sums.contains(&90.0), "{sums:?}");
}

#[test]
fn a_refused_pivot_table_leaves_the_sheet_as_it_was() {
    let mut worker = worker(&sales());
    let found = view(&mut worker, 0, 0);
    let place = found.at.col.0;
    // On top of its own source, a field that is not there, and no table to change.
    let over = StudioEdit::PivotCreate {
        source: found.source,
        at: CellRef::new(1, 1, 1),
        layout: by_region(),
        rtl: false,
        date: day(),
    };
    let unknown = PivotLayout {
        rows: vec![40],
        ..by_region()
    };
    let nothing = StudioEdit::PivotRefresh {
        at: CellRef::new(1, 1, 1),
        rtl: false,
        date: day(),
    };
    for edit in [over, create(&found, unknown), nothing] {
        assert!(worker.edit(edit).is_err());
    }
    let elsewhere = StudioEdit::PivotRefresh {
        at: CellRef::new(77, 1, 1),
        rtl: false,
        date: day(),
    };
    assert!(worker.edit(elsewhere).is_err());
    assert_eq!(
        worker.ask(StudioAsk::Pivot(area(CellRef::new(77, 0, 0)))),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(view(&mut worker, 0, 0), found);
    assert!(numbers(&mut worker, place).is_empty());
}
