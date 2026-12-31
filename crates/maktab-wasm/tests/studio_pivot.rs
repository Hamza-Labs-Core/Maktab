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
    MAX_STUDIO_CHOICES, MAX_STUDIO_COLUMNS,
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

/// Two columns: a text for each row, or an empty cell, and the number 1.
fn list(texts: impl Iterator<Item = String>) -> Vec<u8> {
    let mut sheet = Sheet::new("List");
    let mut put = |row: u32, col: u32, value: CellValue| {
        let cell = Cell {
            value,
            ..Default::default()
        };
        sheet.set_cell(row, col, cell);
    };
    put(0, 0, CellValue::text("Order"));
    put(0, 1, CellValue::text("Count"));
    for (row, text) in (1..).zip(texts) {
        if !text.is_empty() {
            put(row, 0, CellValue::text(text));
        }
        put(row, 1, CellValue::Number(1.0));
    }
    let mut book = Workbook::new("List", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    write_xlsx(&book).expect("a workbook")
}

/// How many there are of each order, of only the orders in `keep`.
fn counted(keep: &[&str]) -> PivotLayout {
    PivotLayout {
        rows: vec![0],
        columns: Vec::new(),
        filters: vec![PivotFilter {
            field: 0,
            keep: keep.iter().copied().map(str::to_owned).collect(),
        }],
        values: vec![(1, Summary::Sum)],
    }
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

/// A sign of the line that the engine keeps can be a part of a value, and so can what stands
/// for it there. An empty cell is a value too.
#[test]
fn kept_values_come_back_as_they_were() {
    let odd = ["100%20", "50%25 | off", "a%7Cb", "", "%", "plain"];
    let bytes = list(odd.iter().chain(&odd[..2]).map(|text| (*text).to_owned()));
    let mut worker = worker(&bytes);
    let found = view(&mut worker, 0, 0);
    let mut sorted = odd.map(str::to_owned);
    sorted.sort_unstable();
    assert_eq!(found.fields[0].values, sorted);
    assert!(found.fields[0].whole && found.fields[1].whole);

    let place = found.at.col.0;
    let layout = counted(&["100%20", "", "50%25 | off"]);
    worker
        .edit(create(&found, layout.clone()))
        .expect("a table");
    assert_eq!(view(&mut worker, 2, place).layout, Some(layout));
    // Two, one and two of them, and all five.
    let mut sums = numbers(&mut worker, place);
    sums.sort_unstable_by(f64::total_cmp);
    assert_eq!(sums, [1.0, 2.0, 2.0, 5.0]);
}

/// Only some of the values of a long field are listed. To keep a few of those would leave out
/// rows that nobody was asked about.
#[test]
fn a_field_with_too_many_values_is_not_filtered() {
    let many = MAX_STUDIO_CHOICES + 1;
    let bytes = list((0..many).map(|n| format!("order {n}")));
    let mut worker = worker(&bytes);
    let found = view(&mut worker, 0, 0);
    let orders = &found.fields[0];
    assert!(!orders.whole && orders.values.len() == MAX_STUDIO_CHOICES);
    assert!(found.fields[1].whole);
    let place = found.at.col.0;
    assert_eq!(
        worker.edit(create(&found, counted(&["order 1"]))),
        Err(WebErrorCode::Unsupported)
    );
    assert!(numbers(&mut worker, place).is_empty());

    // Without a choice every row is counted.
    let total = PivotLayout {
        rows: Vec::new(),
        ..counted(&[])
    };
    worker.edit(create(&found, total)).expect("a table");
    let sums = numbers(&mut worker, place);
    assert_eq!(sums, [many as f64]);
    let change = StudioEdit::PivotChange {
        at: CellRef::new(1, 2, place),
        layout: counted(&["order 1"]),
        rtl: false,
        date: day(),
    };
    assert_eq!(worker.edit(change), Err(WebErrorCode::Unsupported));
    assert_eq!(numbers(&mut worker, place), sums);

    // One value fewer, and all of them are listed.
    let bytes = list((1..many).map(|n| format!("order {n}")));
    let mut worker = self::worker(&bytes);
    let found = view(&mut worker, 0, 0);
    assert!(found.fields[0].whole);
    worker
        .edit(create(&found, counted(&["order 1"])))
        .expect("a table");
}

/// The search for the ends of a table stops upward as it does downward, and a part of a table is
/// never taken for all of it.
#[test]
fn the_ends_of_a_very_long_table_are_not_searched_for_ever() {
    const MOST: u32 = 20_000;
    let last = MOST + 10;
    let mut worker = worker(&list((0..last).map(|_| "same".to_owned())));
    for row in [0, last] {
        let found = view(&mut worker, row, 0);
        let source = &found.source;
        assert_eq!(source.end_row - source.start_row, MOST, "from row {row}");
        assert!(source.start_row == row || source.end_row == row);
        assert!(!found.ready, "from row {row}");
    }
    // Whoever selects all of it gets all of it.
    let whole = GridArea {
        end_row: last,
        end_col: 1,
        ..area(CellRef::new(1, 0, 0))
    };
    let Ok(StudioView::Pivot(found)) = worker.ask(StudioAsk::Pivot(whole)) else {
        panic!("no fields");
    };
    assert!(found.ready && found.source == whole);
    assert!(!found.fields[0].whole, "not every row was looked at");
}

/// A heading and a number in each column.
fn wide(columns: u32) -> Vec<u8> {
    let mut sheet = Sheet::new("Wide");
    let mut put = |row: u32, col: u32, value: CellValue| {
        let cell = Cell {
            value,
            ..Default::default()
        };
        sheet.set_cell(row, col, cell);
    };
    for col in 0..columns {
        put(0, col, CellValue::text(format!("Day {col}")));
        put(1, col, CellValue::Number(1.0));
    }
    let mut book = Workbook::new("Wide", SourceFormat::Xlsx);
    book.sheets.push(sheet);
    write_xlsx(&book).expect("a workbook")
}

/// A table with more columns than the panel takes is never cut without a word, on neither side.
#[test]
fn a_part_of_a_very_wide_table_is_not_taken_for_all_of_it() {
    const MOST: u32 = MAX_STUDIO_COLUMNS as u32;
    let mut all = worker(&wide(MOST));
    let found = view(&mut all, 0, 0);
    assert_eq!(
        (found.source.start_col, found.source.end_col),
        (0, MOST - 1)
    );
    assert!(found.ready);

    let mut worker = worker(&wide(MOST + 1));
    for col in [0, MOST] {
        let found = view(&mut worker, 0, col);
        let source = &found.source;
        assert_eq!(source.end_col - source.start_col, MOST - 1, "from {col}");
        assert!(source.start_col == col || source.end_col == col);
        assert!(!found.ready, "from column {col}");
    }
    // Whoever selects a part by hand means that part, as far as it is not too wide itself.
    for (last, is_ready) in [(MOST - 1, true), (MOST, false)] {
        let part = GridArea {
            end_row: 1,
            end_col: last,
            ..area(CellRef::new(1, 0, 0))
        };
        let Ok(StudioView::Pivot(found)) = worker.ask(StudioAsk::Pivot(part)) else {
            panic!("no fields");
        };
        assert_eq!(found.source, part);
        assert_eq!(found.ready, is_ready, "up to column {last}");
    }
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
