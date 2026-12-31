//! The side panel of the open document: what it asks for, what a press does, what it says
//! in both languages, and how the worker's answers come back to it.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/worker.rs");
}
use shared::*;

use maktab_protocol::web::pdf::{PageSlotId, SlotRect};
use maktab_protocol::web::sheet::{CellRef, ColId, RowId, SheetId};
use maktab_protocol::web::studio::{
    Arrange, DesignKind, DesignShape, DesignView, DesignsView, FieldFault, FieldKind, FieldView,
    FormView, GridArea, LaneView, LayerView, LayersView, PivotField, PivotFilter, PivotLayout,
    PivotView, PoolView, StudioAsk, StudioEdit, StudioView, Summary, MAX_FIELD_TEXT_BYTES,
    MAX_IMPORT_BYTES, MAX_IMPORT_CHUNK_BYTES, MAX_RECIPIENT_BYTES, MAX_REDACT_AREAS,
};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::studio::{
    hex_of, merge_marker, table_of_json, title, unturned, Act, Button, Effect, Field, Place, Row,
    StudioState, THEMES,
};
use maktab_web::supervisor::StudioTopic;

fn en() -> LocaleStrings {
    LocaleStrings::load(Locale::En)
}

fn ar() -> LocaleStrings {
    LocaleStrings::load(Locale::Ar)
}

/// The panel of one app, after it was opened.
fn open(engine: WebEngine, place: &Place) -> StudioState {
    let mut state = StudioState::default();
    state.show(engine, place);
    state
}

fn problem(state: &StudioState) -> String {
    state.problem(&en()).expect("the panel says what is wrong")
}

fn fields(rows: &[Row]) -> Vec<Field> {
    rows.iter()
        .flat_map(|row| match row {
            Row::Field(field) => vec![field.clone()],
            Row::Fields(fields) => fields.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn value_of(rows: &[Row], act: Act) -> String {
    let fields = fields(rows);
    let field = fields.iter().find(|field| field.act == act);
    field.expect("the field is shown").value.clone()
}

fn buttons(rows: &[Row]) -> Vec<Button> {
    rows.iter()
        .flat_map(|row| match row {
            Row::Tabs(buttons) | Row::Actions(buttons) => buttons.clone(),
            Row::Items(items) => items.iter().flat_map(|item| item.tools.clone()).collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn button_of(rows: &[Row], act: Act) -> Button {
    let buttons = buttons(rows);
    let button = buttons.into_iter().find(|button| button.act == act);
    button.expect("the button is shown")
}

fn checks(rows: &[Row]) -> Vec<(Act, String, bool)> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Check { act, label, on, .. } => Some((*act, label.clone(), *on)),
            _ => None,
        })
        .collect()
}

fn notes(rows: &[Row]) -> Vec<(String, bool)> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Note { text, bad } => Some((text.clone(), *bad)),
            _ => None,
        })
        .collect()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// The one edit a press makes.
fn edit_of(effects: Vec<Effect>) -> StudioEdit {
    let [Effect::Edit(edits)] = effects.as_slice() else {
        panic!("one change is made, not {effects:?}");
    };
    assert_eq!(edits.len(), 1);
    edits[0].clone()
}

#[test]
fn each_app_has_its_own_panel_and_asks_about_its_own_document() {
    let cells = GridArea {
        sheet: SheetId(2),
        start_row: 1,
        start_col: 1,
        end_row: 9,
        end_col: 4,
    };
    let place = Place {
        cells,
        page: 3,
        ..Place::default()
    };
    for (engine, ask) in [
        (WebEngine::Nosos, StudioAsk::Merge),
        (WebEngine::Jadawel, StudioAsk::Pivot(cells)),
        (WebEngine::Shara2e7, StudioAsk::Designs),
        (WebEngine::Rosoom, StudioAsk::Layers { page: 3 }),
        (WebEngine::Wathaeq, StudioAsk::Form),
    ] {
        let mut state = StudioState::default();
        assert!(!state.is_open());
        assert_eq!(
            state.refresh(&place),
            Vec::new(),
            "a closed panel asks nothing"
        );
        assert_eq!(state.show(engine, &place), vec![Effect::Ask(ask.clone())]);
        assert_eq!(ask.engine(), engine);
        assert!(state.is_open());
        state.close();
        assert!(!state.is_open());
    }
    let titles = |t: &LocaleStrings| -> Vec<String> {
        [
            WebEngine::Nosos,
            WebEngine::Jadawel,
            WebEngine::Shara2e7,
            WebEngine::Rosoom,
            WebEngine::Wathaeq,
        ]
        .iter()
        .map(|engine| title(*engine, t).clone())
        .collect()
    };
    assert_eq!(
        titles(&en()),
        [
            "Mail merge",
            "PivotTable",
            "Layouts and master",
            "Layers and lanes",
            "Form, pages and redaction"
        ]
    );
    for title in titles(&ar()) {
        assert!(title
            .chars()
            .any(|ch| ('\u{0600}'..='\u{06ff}').contains(&ch)));
    }
}

#[test]
fn a_json_list_becomes_the_table_that_the_worker_reads() {
    let json = "\u{feff}[
        {\"الاسم\": \"ريم\", \"City\": \"Taif, \\\"high\\\"\", \"Due\": 12.5},
        {\"City\": \"أبها\", \"Paid\": true, \"الاسم\": null}
    ]";
    assert_eq!(
        table_of_json(json).unwrap(),
        "\"الاسم\",\"City\",\"Due\",\"Paid\"\n\
         \"ريم\",\"Taif, \"\"high\"\"\",\"12.5\",\"\"\n\
         \"\",\"أبها\",\"\",\"true\"\n"
    );
    for bad in [
        "",
        "[]",
        "[{}]",
        "{\"a\": 1}",
        "[1, 2]",
        "[{\"a\": [1]}]",
        "[{\"a\": {\"b\": 1}}]",
        "[{\"a\": 1}",
    ] {
        assert_eq!(table_of_json(bad), Err(WebErrorCode::BadFrame), "{bad}");
    }
    let wide: Vec<String> = (0..257).map(|key| format!("\"k{key}\": 1")).collect();
    let wide = format!("[{{{}}}]", wide.join(","));
    assert_eq!(table_of_json(&wide), Err(WebErrorCode::Limit));
}

#[test]
fn a_json_list_has_plain_values_and_no_more_than_the_worker_takes() {
    for number in ["0", "-0.5e+3", "12", "1E9", "0.25"] {
        let json = format!("[{{\"a\": {number}}}]");
        let table = format!("\"a\"\n\"{number}\"\n");
        assert_eq!(table_of_json(&json), Ok(table), "{number}");
    }
    for value in ["01", "1.", ".5", "+1", "1e", "-", "NaN", "yes", "\"open"] {
        let json = format!("[{{\"a\": {value}}}]");
        assert_eq!(table_of_json(&json), Err(WebErrorCode::BadFrame), "{value}");
    }
    for bad in [
        "[{\"a\": 1,}]",
        "[{\"a\": 1 \"b\": 2}]",
        "[{\"a\" 1}]",
        "[{\"a\": 1},]",
        "[{\"a\": 1}] [",
        "[{a: 1}]",
        "[{\"a\"",
    ] {
        assert_eq!(table_of_json(bad), Err(WebErrorCode::BadFrame), "{bad}");
    }

    let list = |records: usize, first: usize, others: usize| {
        let record = |keys: usize| {
            let keys: Vec<String> = (0..keys).map(|key| format!("\"k{key}\":1")).collect();
            format!("{{{}}}", keys.join(","))
        };
        let mut all = vec![record(others); records];
        all[0] = record(first);
        format!("[{}]", all.join(","))
    };
    let limit = Err(WebErrorCode::Limit);
    assert!(table_of_json(&list(10_000, 1, 1)).is_ok());
    assert_eq!(table_of_json(&list(10_001, 1, 1)), limit);
    assert_eq!(table_of_json(&list(1_000, 256, 256)), limit);
    // One long recipient makes all of them as long in the table.
    assert_eq!(table_of_json(&list(10_000, 26, 1)), limit);
    // A list that is given up early is not read to its broken end.
    let mut broken = list(10_001, 1, 1);
    broken.truncate(broken.len() - 1);
    broken.push_str(",oops");
    assert_eq!(table_of_json(&broken), limit);
    let large = format!("[{}]", " ".repeat(MAX_RECIPIENT_BYTES as usize));
    assert_eq!(table_of_json(&large), limit);
}

#[test]
fn a_recipient_list_is_taken_by_the_kind_of_its_file() {
    let place = Place::default();
    let mut state = open(WebEngine::Nosos, &place);
    assert_eq!(state.act(Act::PickList, "", &place), vec![Effect::PickList]);

    let table: Rc<[u8]> = Rc::from(&b"Name,City\nReem,Taif\n"[..]);
    assert_eq!(
        state.take_list("list.CSV", table.to_vec()),
        vec![Effect::List(false, Rc::clone(&table))]
    );
    assert!(state.is_busy());
    for tabs in ["list.tsv", "LIST.TAB"] {
        assert_eq!(
            state.take_list(tabs, table.to_vec()),
            vec![Effect::List(true, Rc::clone(&table))]
        );
    }
    let json = b"[{\"Name\": \"Reem\"}]".to_vec();
    assert_eq!(
        state.take_list("list.json", json),
        vec![Effect::List(false, Rc::from(&b"\"Name\"\n\"Reem\"\n"[..]))]
    );

    let mut state = open(WebEngine::Nosos, &place);
    for (name, bytes, says) in [
        ("empty.csv", Vec::new(), en().studio_list_unread.clone()),
        ("bad.json", b"[1]".to_vec(), en().studio_list_unread.clone()),
        ("bad.json", vec![0xff], en().studio_list_unread.clone()),
        (
            "large.csv",
            vec![b'a'; MAX_RECIPIENT_BYTES as usize + 1],
            en().studio_list_large.clone(),
        ),
    ] {
        assert_eq!(state.take_list(name, bytes), Vec::new());
        assert_eq!(problem(&state), says);
        assert!(!state.is_busy());
    }
}

#[test]
fn a_merge_shows_one_recipient_after_another_and_makes_the_letters() {
    let place = Place {
        arabic: true,
        ..Place::default()
    };
    let mut state = open(WebEngine::Nosos, &place);
    let merge = |rows: u32| StudioView::Merge {
        columns: strings(&["Name", "City"]),
        rows,
        used: strings(&["Name"]),
    };
    let first = |index: u32| {
        vec![Effect::Ask(StudioAsk::Recipient {
            index,
            arabic: true,
        })]
    };
    assert_eq!(
        state.answered(StudioTopic::Recipients, merge(3), &place),
        first(0)
    );
    let values = |index: u32, name: &str| StudioView::Recipient {
        index,
        values: strings(&[name, "Taif"]),
    };
    state.answered(StudioTopic::Recipient(0), values(0, "Reem"), &place);
    let rows = state.rows(&place, &en());
    assert!(rows.contains(&Row::Pairs(vec![
        ("Name".to_owned(), "Reem".to_owned()),
        ("City".to_owned(), "Taif".to_owned()),
    ])));
    assert!(button_of(&rows, Act::Step(false)).off);
    assert!(!button_of(&rows, Act::Step(true)).off);

    // Both ends hold, and a late answer about another recipient is left out.
    assert_eq!(state.act(Act::Step(false), "", &place), Vec::new());
    assert_eq!(state.act(Act::Step(true), "", &place), first(1));
    assert_eq!(state.act(Act::Step(true), "", &place), first(2));
    assert_eq!(state.act(Act::Step(true), "", &place), Vec::new());
    state.answered(StudioTopic::Recipient(1), values(1, "Late"), &place);
    state.answered(StudioTopic::Recipient(2), values(2, "Sami"), &place);
    let rows = state.rows(&place, &en());
    assert!(!format!("{rows:?}").contains("Late"));
    assert!(format!("{rows:?}").contains("Sami"));
    assert!(button_of(&rows, Act::Step(true)).off);

    // The marker goes where the caret is.
    assert_eq!(merge_marker("City"), "\u{27e6}MERGEFIELD City\u{27e7}");
    assert_eq!(
        state.act(Act::Insert(1), "", &place),
        vec![Effect::Insert(merge_marker("City"))]
    );
    assert_eq!(state.act(Act::Insert(9), "", &place), Vec::new());
    assert_eq!(state.act(Act::InsertNamed, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_name_needed);
    state.act(Act::FieldName, "  المدينة ", &place);
    assert_eq!(
        state.act(Act::InsertNamed, "", &place),
        vec![Effect::Insert(merge_marker("المدينة"))]
    );

    // Letters are counted from 1 on screen, and from 0 for the worker.
    assert_eq!(value_of(&state.rows(&place, &en()), Act::LettersFrom), "1");
    assert_eq!(value_of(&state.rows(&place, &en()), Act::LettersTo), "3");
    state.act(Act::LettersFrom, "٢", &place);
    assert_eq!(
        state.act(Act::MakeLetters, "", &place),
        vec![Effect::Ask(StudioAsk::Letters {
            first: 1,
            count: 2,
            arabic: true,
        })]
    );
    assert!(state.is_busy());
    state.letters_done();
    assert!(!state.is_busy());
    for (from, to) in [("0", "3"), ("3", "2"), ("1", "4")] {
        state.act(Act::LettersFrom, from, &place);
        state.act(Act::LettersTo, to, &place);
        assert_eq!(state.act(Act::MakeLetters, "", &place), Vec::new());
        assert_eq!(problem(&state), en().studio_range_wrong);
    }

    // A long list is never written all at once.
    state.answered(StudioTopic::Recipients, merge(5000), &place);
    assert_eq!(value_of(&state.rows(&place, &en()), Act::LettersTo), "1000");
    state.act(Act::LettersTo, "1001", &place);
    assert_eq!(state.act(Act::MakeLetters, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_letters_many);
}

#[test]
fn a_field_without_a_column_is_named_and_holds_the_letters_back() {
    let place = Place::default();
    let mut state = open(WebEngine::Nosos, &place);
    state.answered(
        StudioTopic::Recipients,
        StudioView::Merge {
            columns: strings(&["Name"]),
            rows: 2,
            used: strings(&["Name", "Street"]),
        },
        &place,
    );
    let rows = state.rows(&place, &en());
    let said = "The list has no column for: Street".to_owned();
    assert!(notes(&rows).contains(&(said, true)));
    assert!(button_of(&rows, Act::MakeLetters).off);

    state.failed(StudioTopic::Letters, WebErrorCode::Conflict);
    assert_eq!(problem(&state), en().studio_letters_unknown);
    state.failed(StudioTopic::Letters, WebErrorCode::Unsupported);
    assert_eq!(problem(&state), en().studio_letters_failed);
    // The worker goes on with the list it had, so the panel asks what that is.
    assert_eq!(
        state.failed(StudioTopic::Recipients, WebErrorCode::Limit),
        vec![Effect::Ask(StudioAsk::Merge)]
    );
    assert_eq!(problem(&state), en().studio_list_large);
    state.failed(StudioTopic::Recipients, WebErrorCode::BadFrame);
    assert_eq!(problem(&state), en().studio_list_unread);
}

/// The writer of the letters finds a column whichever way its name is written, and it puts
/// greetings and addresses together itself.
#[test]
fn fields_that_the_writer_fills_in_do_not_hold_the_letters_back() {
    let place = Place::default();
    let unknown = |columns: &[&str], used: &[&str]| -> Vec<String> {
        let mut state = open(WebEngine::Nosos, &place);
        let view = StudioView::Merge {
            columns: strings(columns),
            rows: 2,
            used: strings(used),
        };
        state.answered(StudioTopic::Recipients, view, &place);
        let rows = state.rows(&place, &en());
        let bad: Vec<String> = notes(&rows)
            .into_iter()
            .filter_map(|(text, bad)| bad.then_some(text))
            .collect();
        assert_eq!(button_of(&rows, Act::MakeLetters).off, !bad.is_empty());
        bad
    };
    let made = ["NososGreeting", "NososAddress"];
    assert!(unknown(&["Name", "City"], &["NAME", "city"]).is_empty());
    for name in ["name", "Full Name", "الاسم", "اسم"] {
        assert!(unknown(&[name, "City"], &made).is_empty(), "{name}");
    }
    let bad = unknown(&["City"], &made);
    assert_eq!(bad.len(), 1);
    assert!(bad[0].contains("NososGreeting") && !bad[0].contains("NososAddress"));

    let mut state = open(WebEngine::Nosos, &place);
    let view = StudioView::Merge {
        columns: strings(&["City"]),
        rows: 1,
        used: strings(&["CITY"]),
    };
    state.answered(StudioTopic::Recipients, view, &place);
    let rows = state.rows(&place, &en());
    let metas = rows.iter().find_map(|row| match row {
        Row::Items(items) => Some(items[0].meta.clone()),
        _ => None,
    });
    assert_eq!(metas, Some(en().studio_in_letter.clone()));
}

fn source() -> GridArea {
    GridArea {
        sheet: SheetId(1),
        start_row: 0,
        start_col: 0,
        end_row: 6,
        end_col: 2,
    }
}

fn pivot(layout: Option<PivotLayout>) -> StudioView {
    StudioView::Pivot(PivotView {
        source: source(),
        fields: [
            ("Region", &["East", "West"][..]),
            ("Year", &["2025"]),
            ("Sales", &[]),
        ]
        .iter()
        .map(|(name, values)| PivotField {
            name: (*name).to_owned(),
            values: strings(values),
            whole: true,
        })
        .collect(),
        layout,
        ready: true,
        at: CellRef {
            sheet: SheetId(1),
            row: RowId(0),
            col: ColId(4),
        },
    })
}

#[test]
fn a_pivot_table_is_put_together_made_changed_and_refreshed() {
    let place = Place {
        cells: source(),
        ..Place::default()
    };
    let mut state = open(WebEngine::Jadawel, &place);
    state.answered(StudioTopic::Pivot, pivot(None), &place);
    let rows = state.rows(&place, &en());
    assert!(format!("{rows:?}").contains("A1:C7"));
    assert_eq!(value_of(&rows, Act::PivotAt), "E1");

    assert_eq!(state.act(Act::MakePivot, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_pivot_values);

    // A field is a row or a column, never both.
    state.act(Act::PivotRow(0), "", &place);
    state.act(Act::PivotColumn(0), "", &place);
    let rows = state.rows(&place, &en());
    assert_eq!(button_of(&rows, Act::PivotRow(0)).on, Some(false));
    assert_eq!(button_of(&rows, Act::PivotColumn(0)).on, Some(true));
    state.act(Act::PivotRow(0), "", &place);
    state.act(Act::PivotColumn(1), "", &place);
    state.act(Act::PivotValue(2), "", &place);
    let average = Summary::ALL
        .iter()
        .position(|by| *by == Summary::Average)
        .unwrap();
    state.act(Act::PivotBy(0), &average.to_string(), &place);

    // Every value counts until one is taken out. The last one cannot be.
    state.act(Act::PivotFilter(0), "", &place);
    let kept = |state: &StudioState| -> Vec<bool> {
        let rows = state.rows(&Place::default(), &en());
        checks(&rows).iter().map(|(.., on)| *on).collect()
    };
    assert_eq!(kept(&state), [true, true]);
    state.act(Act::PivotKeep(0, 0), "", &place);
    assert_eq!(kept(&state), [false, true]);
    state.act(Act::PivotKeep(0, 1), "", &place);
    assert_eq!(kept(&state), [false, true]);

    state.act(Act::PivotAt, "nowhere", &place);
    assert_eq!(state.act(Act::MakePivot, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_cell_wrong);
    state.act(Act::PivotAt, " f٣ ", &place);
    let layout = PivotLayout {
        rows: vec![0],
        columns: vec![1],
        filters: vec![PivotFilter {
            field: 0,
            keep: strings(&["West"]),
        }],
        values: vec![(2, Summary::Average)],
    };
    let at = CellRef {
        sheet: SheetId(1),
        row: RowId(2),
        col: ColId(5),
    };
    assert_eq!(
        edit_of(state.act(Act::MakePivot, "", &place)),
        StudioEdit::PivotCreate {
            source: source(),
            at,
            layout: layout.clone(),
            rtl: false,
            date: place.today,
        }
    );
    assert!(state.is_busy());

    // The panel goes on with the new table, and not with the cells it was made of.
    let corner = GridArea {
        sheet: SheetId(1),
        start_row: 2,
        start_col: 5,
        end_row: 2,
        end_col: 5,
    };
    assert_eq!(
        state.changed(&place),
        vec![Effect::Ask(StudioAsk::Pivot(corner))]
    );
    state.answered(StudioTopic::Pivot, pivot(Some(layout.clone())), &place);
    let rows = state.rows(&place, &en());
    assert!(fields(&rows).iter().all(|field| field.act != Act::PivotAt));
    state.act(Act::PivotColumn(1), "", &place);
    assert_eq!(
        edit_of(state.act(Act::MakePivot, "", &place)),
        StudioEdit::PivotChange {
            at,
            layout: PivotLayout {
                columns: Vec::new(),
                ..layout
            },
            rtl: false,
            date: place.today,
        }
    );
    assert_eq!(
        edit_of(state.act(Act::RefreshPivot, "", &place)),
        StudioEdit::PivotRefresh {
            at,
            rtl: false,
            date: place.today,
        }
    );
}

/// To keep a few of the values that are listed would silently leave out all the others.
#[test]
fn a_field_with_more_values_than_are_listed_is_not_filtered_by_them() {
    let place = Place {
        cells: source(),
        ..Place::default()
    };
    let mut state = open(WebEngine::Jadawel, &place);
    let StudioView::Pivot(mut view) = pivot(None) else {
        unreachable!()
    };
    view.fields[0].whole = false;
    state.answered(StudioTopic::Pivot, StudioView::Pivot(view), &place);
    state.act(Act::PivotFilter(0), "", &place);
    state.act(Act::PivotFilter(1), "", &place);
    for t in [en(), ar()] {
        let rows = state.rows(&place, &t);
        assert!(notes(&rows).contains(&(t.studio_values_partial.clone(), true)));
        let off = |of: usize| -> Vec<bool> {
            let own = |act: &Act| matches!(act, Act::PivotKeep(filter, _) if *filter == of);
            rows.iter()
                .filter_map(|row| match row {
                    Row::Check { act, off, .. } if own(act) => Some(*off),
                    _ => None,
                })
                .collect()
        };
        assert_eq!((off(0), off(1)), (vec![true, true], vec![false]));
    }
    assert_eq!(state.act(Act::PivotKeep(0, 0), "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_values_partial);
    state.act(Act::PivotValue(2), "", &place);
    let StudioEdit::PivotCreate { layout, .. } = edit_of(state.act(Act::MakePivot, "", &place))
    else {
        panic!("a PivotTable is made");
    };
    assert!(layout.filters.iter().all(|filter| filter.keep.is_empty()));
}

#[test]
fn a_place_without_room_leaves_the_pivot_table_to_be_made_again() {
    let place = Place {
        cells: source(),
        ..Place::default()
    };
    let mut state = open(WebEngine::Jadawel, &place);
    state.answered(StudioTopic::Pivot, pivot(None), &place);
    state.act(Act::PivotValue(2), "", &place);
    edit_of(state.act(Act::MakePivot, "", &place));
    state.refused(WebErrorCode::Conflict);
    assert_eq!(problem(&state), en().studio_pivot_place);
    assert_eq!(state.problem(&ar()), Some(ar().studio_pivot_place.clone()));
    assert!(!state.is_busy());
    // It is still about the cells that were chosen, and the layout is kept.
    assert_eq!(
        state.refresh(&place),
        vec![Effect::Ask(StudioAsk::Pivot(source()))]
    );
    state.act(Act::PivotAt, "H1", &place);
    assert!(matches!(
        edit_of(state.act(Act::MakePivot, "", &place)),
        StudioEdit::PivotCreate { at, .. } if at.col == ColId(7)
    ));

    // Cells without headings say what they need.
    let other = Place {
        cells: GridArea {
            start_col: 3,
            end_col: 3,
            ..source()
        },
        ..Place::default()
    };
    assert_eq!(
        state.act(Act::UseSelection, "", &other),
        vec![Effect::Ask(StudioAsk::Pivot(other.cells))]
    );
    let StudioView::Pivot(view) = pivot(None) else {
        unreachable!()
    };
    let view = PivotView {
        ready: false,
        source: other.cells,
        ..view
    };
    state.answered(StudioTopic::Pivot, StudioView::Pivot(view), &other);
    let rows = state.rows(&other, &en());
    assert!(notes(&rows).contains(&(en().studio_pivot_headings.clone(), true)));
    assert!(buttons(&rows)
        .iter()
        .all(|button| button.act != Act::MakePivot));
}

fn shape(id: u32, kind: DesignKind) -> DesignShape {
    DesignShape {
        id,
        kind,
        name: format!("Box {id}"),
        bounds: [10, 20, 300, 100],
        color: Some([1, 2, 3]),
        points: 18,
        rtl: false,
    }
}

fn designs() -> StudioView {
    StudioView::Designs(DesignsView {
        layouts: strings(&["Title", "Two parts"]),
        designs: vec![
            DesignView {
                name: "Office".to_owned(),
                master: true,
                background: Some([250, 250, 250]),
                shapes: vec![shape(4, DesignKind::Rectangle), shape(5, DesignKind::Other)],
            },
            DesignView {
                name: "Title".to_owned(),
                master: false,
                background: None,
                shapes: Vec::new(),
            },
        ],
        accent: THEMES[2],
        size: [1280, 720],
        more: false,
    })
}

#[test]
fn slides_get_layouts_and_masters_get_colours_and_objects() {
    let place = Place {
        slide: Some(77),
        slides: vec![77, 78, 79],
        ..Place::default()
    };
    let viewing = Place {
        can_edit: false,
        ..Place::default()
    };
    let mut state = StudioState::default();
    assert_eq!(
        state.show(WebEngine::Shara2e7, &viewing),
        Vec::new(),
        "a deck that is only shown has no masters yet"
    );
    let rows = state.rows(&viewing, &en());
    assert!(button_of(&rows, Act::EditSlides).main);
    assert_eq!(
        state.act(Act::EditSlides, "", &viewing),
        vec![Effect::EditSlides]
    );

    state.refresh(&place);
    state.answered(StudioTopic::Designs, designs(), &place);
    state.act(Act::Layout(1), "", &place);
    let apply = |slides: &[u64]| StudioEdit::LayoutApply {
        slides: slides.to_vec(),
        layout: 1,
        rtl: false,
    };
    assert_eq!(
        edit_of(state.act(Act::LayoutOn(false), "", &place)),
        apply(&[77])
    );
    assert_eq!(
        edit_of(state.act(Act::LayoutOn(true), "", &place)),
        apply(&[77, 78, 79])
    );

    let rows = state.rows(&place, &en());
    let swatches = rows.iter().find_map(|row| match row {
        Row::Swatches(swatches) => Some(swatches),
        _ => None,
    });
    let on: Vec<bool> = swatches.unwrap().iter().map(|swatch| swatch.3).collect();
    assert_eq!(on, [false, false, true, false, false, false]);
    assert_eq!(
        edit_of(state.act(Act::Theme(4), "", &place)),
        StudioEdit::DesignColors { theme: 4 }
    );
    assert_eq!(
        edit_of(state.act(Act::Background, &hex_of([0x0a, 0xb0, 0xff]), &place)),
        StudioEdit::DesignBackground {
            design: 0,
            color: [0x0a, 0xb0, 0xff],
        }
    );
    assert_eq!(state.act(Act::Background, "blue", &place), Vec::new());

    // One object, placed, painted, named and taken away.
    state.act(Act::Shape(0), "", &place);
    let put = |state: &mut StudioState, act: Act, value: &str| match edit_of(
        state.act(act, value, &place),
    ) {
        StudioEdit::DesignPut { design: 0, shape } => shape,
        other => panic!("not an object of the master: {other:?}"),
    };
    assert_eq!(
        put(&mut state, Act::ShapeSide(0), "-٤٠").bounds,
        [-40, 20, 300, 100]
    );
    assert_eq!(
        put(&mut state, Act::ShapeSide(3), "250").bounds,
        [10, 20, 300, 250]
    );
    assert_eq!(state.act(Act::ShapeSide(2), "0", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_number_wrong);
    assert_eq!(
        put(&mut state, Act::ShapeColor, "#ffffff").color,
        Some([255; 3])
    );
    assert_eq!(put(&mut state, Act::ShapeName, " شعار ").name, "شعار");
    let added = put(&mut state, Act::AddShape(DesignKind::Ellipse), "");
    assert_eq!((added.id, added.color), (0, Some(THEMES[2])));
    assert!(added.bounds[0] + added.bounds[2] <= 1280 && added.bounds[2] > 0);
    assert_eq!(
        put(&mut state, Act::AddShape(DesignKind::Title), "").color,
        None,
        "text has the colour of the theme"
    );
    assert_eq!(
        edit_of(state.act(Act::RemoveShape, "", &place)),
        StudioEdit::DesignRemove {
            design: 0,
            shape: 4,
        }
    );
    assert_eq!(state.act(Act::RemoveShape, "", &place), Vec::new());
    state.act(Act::Design(0), "1", &place);
    assert!(matches!(
        edit_of(state.act(Act::Background, "#000000", &place)),
        StudioEdit::DesignBackground { design: 1, .. }
    ));
}

fn layers(page: u32) -> StudioView {
    let layer = |name: &str, hidden, locked| LayerView {
        name: name.to_owned(),
        hidden,
        locked,
        items: 2,
    };
    StudioView::Layers(LayersView {
        page,
        active: 1,
        layers: vec![layer("Base", false, false), layer("Review", true, true)],
        pools: vec![PoolView {
            id: 30,
            name: "Orders".to_owned(),
            down: true,
            lanes: vec![LaneView {
                id: 31,
                name: "Sales".to_owned(),
                size: 160,
            }],
        }],
        more: false,
    })
}

#[test]
fn layers_and_lanes_of_a_page_are_changed_and_the_page_is_arranged() {
    let place = Place {
        page: 2,
        ..Place::default()
    };
    let mut state = open(WebEngine::Rosoom, &place);
    state.answered(StudioTopic::Layers(2), layers(2), &place);
    assert!(!state.is_behind(&place));
    assert!(state.is_behind(&Place::default()));

    let mut press = |act: Act, value: &str| edit_of(state.act(act, value, &place));
    let changed = |layer: u16, name: &str, hidden, locked| StudioEdit::LayerChange {
        page: 2,
        layer,
        name: name.to_owned(),
        hidden,
        locked,
    };
    assert_eq!(
        press(Act::Layer(0), ""),
        StudioEdit::LayerActive { page: 2, layer: 0 }
    );
    assert_eq!(
        press(Act::HideLayer(0), ""),
        changed(0, "Base", true, false)
    );
    assert_eq!(
        press(Act::LockLayer(1), ""),
        changed(1, "Review", true, false)
    );

    let mut state = open(WebEngine::Rosoom, &place);
    state.answered(StudioTopic::Layers(2), layers(2), &place);
    state.act(Act::RenameLayer(1), "", &place);
    assert_eq!(
        value_of(&state.rows(&place, &en()), Act::LayerName),
        "Review"
    );
    assert_eq!(
        edit_of(state.act(Act::LayerName, " المراجعة ", &place)),
        changed(1, "المراجعة", true, true)
    );
    assert_eq!(state.act(Act::AddLayer, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_name_needed);
    state.act(Act::NewLayer, "Notes", &place);
    assert_eq!(
        edit_of(state.act(Act::AddLayer, "", &place)),
        StudioEdit::LayerAdd {
            page: 2,
            name: "Notes".to_owned(),
        }
    );

    state.act(Act::PoolTitle, "Returns", &place);
    state.act(Act::PoolLanes, "99", &place);
    let StudioEdit::PoolInsert { title, lanes, .. } = edit_of(state.act(Act::AddPool, "", &place))
    else {
        panic!("a pool is added");
    };
    assert_eq!((title.as_str(), lanes.len()), ("Returns", 12));
    assert_eq!(lanes[0], "Lane 1");
    let arabic = Place {
        arabic: true,
        ..place.clone()
    };
    assert!(matches!(
        edit_of(state.act(Act::AddPool, "", &arabic)),
        StudioEdit::PoolInsert { lanes, rtl: true, .. } if lanes[0] == "المسار 1"
    ));

    assert_eq!(state.act(Act::LaneSize, "200", &place), Vec::new());
    state.act(Act::Lane(31), "", &place);
    assert_eq!(value_of(&state.rows(&place, &en()), Act::LaneSize), "160");
    assert_eq!(state.act(Act::LaneSize, "10", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_number_wrong);
    assert_eq!(
        edit_of(state.act(Act::LaneSize, "٢٠٠", &place)),
        StudioEdit::LaneSize {
            page: 2,
            lane: 31,
            size: 200,
        }
    );
    state.act(Act::LaneName, "Store", &place);
    assert_eq!(
        edit_of(state.act(Act::AddLane, "", &place)),
        StudioEdit::LaneAdd {
            page: 2,
            part: 31,
            name: "Store".to_owned(),
        }
    );
    for (index, by) in Arrange::ALL.iter().enumerate() {
        state.act(Act::ArrangeBy, &index.to_string(), &place);
        assert_eq!(
            edit_of(state.act(Act::ArrangeNow, "", &place)),
            StudioEdit::Arrange { page: 2, by: *by }
        );
    }
    assert_eq!(
        state.act(Act::SaveVisio, "", &place),
        vec![Effect::SaveVisio]
    );

    // Every way to arrange has a name in the list.
    let rows = state.rows(&place, &en());
    let ways = rows.iter().find_map(|row| match row {
        Row::Pick { options, .. } => Some(options.len()),
        _ => None,
    });
    assert_eq!(ways, Some(Arrange::ALL.len()));
}

fn form_field(kind: FieldKind, label: &str, options: &[&str]) -> FieldView {
    FieldView {
        kind,
        label: label.to_owned(),
        text: String::new(),
        on: None,
        items: Vec::new(),
        options: strings(options),
        required: false,
        read_only: false,
        multiline: false,
        multiple: false,
        page: Some(0),
    }
}

fn form() -> FormView {
    FormView {
        fields: vec![
            FieldView {
                required: true,
                ..form_field(FieldKind::Text, "Name", &[])
            },
            FieldView {
                on: Some(0),
                ..form_field(FieldKind::CheckBox, "Agree", &[""])
            },
            FieldView {
                on: Some(0),
                ..form_field(FieldKind::Radio, "Size", &["", ""])
            },
            FieldView {
                multiple: true,
                items: vec![2],
                ..form_field(FieldKind::List, "Days", &["Sat", "Sun", "Mon"])
            },
            form_field(FieldKind::Combo, "", &["Riyadh", "أبها"]),
        ],
        missing: 1,
        more: false,
        adobe_only: false,
        stamp: 7,
    }
}

/// What the panel does when the worker has looked at this text of a field.
fn checked(
    state: &mut StudioState,
    field: u16,
    draft: u32,
    fault: Option<FieldFault>,
) -> Vec<Effect> {
    let view = StudioView::Checked {
        field,
        draft,
        fault,
    };
    state.answered(StudioTopic::Check(field, draft), view, &Place::default())
}

#[test]
fn a_form_field_takes_a_text_only_after_the_worker_agrees() {
    let place = Place::default();
    let mut state = open(WebEngine::Wathaeq, &place);
    state.answered(StudioTopic::Form, StudioView::Form(form()), &place);
    let rows = state.rows(&place, &en());
    assert!(notes(&rows).contains(&("Required fields still empty: 1".to_owned(), true)));
    assert!(fields(&rows)[0].must);

    let check = |field: u16, draft: u32, text: &str| {
        vec![Effect::Ask(StudioAsk::Check {
            field,
            draft,
            text: text.to_owned(),
        })]
    };
    assert_eq!(
        state.act(Act::Field(0), "Reem", &place),
        check(0, 1, "Reem")
    );
    let refused = checked(&mut state, 0, 1, Some(FieldFault::Letter));
    assert_eq!(refused, Vec::new());
    // What was typed stays, and the reason stands beside it.
    let shown = &fields(&state.rows(&place, &en()))[0];
    assert_eq!(shown.value, "Reem");
    assert_eq!(shown.problem, Some(en().studio_fault_letter.clone()));
    let shown = &fields(&state.rows(&place, &ar()))[0];
    assert_eq!(shown.problem, Some(ar().studio_fault_letter.clone()));

    state.act(Act::Field(0), "Sami", &place);
    assert_eq!(
        checked(&mut state, 0, 1, None),
        Vec::new(),
        "an answer about the text before says nothing of this one"
    );
    assert_eq!(
        edit_of(checked(&mut state, 0, 2, None)),
        StudioEdit::FieldText {
            field: 0,
            text: "Sami".to_owned(),
        }
    );
    // An answer about a field that nobody types into changes nothing.
    assert_eq!(checked(&mut state, 3, 2, None), Vec::new());
    let long = "a".repeat(MAX_FIELD_TEXT_BYTES + 1);
    assert_eq!(state.act(Act::Field(0), &long, &place), Vec::new());
    assert_eq!(
        fields(&state.rows(&place, &en()))[0].problem,
        Some(en().studio_fault_long.clone())
    );

    // The first choice of a drop-down list is to choose nothing.
    assert_eq!(state.act(Act::Choice(4), "2", &place), check(4, 4, "أبها"));
    assert_eq!(state.act(Act::Choice(4), "0", &place), check(4, 5, ""));
    let rows = state.rows(&place, &en());
    assert!(rows.iter().any(|row| matches!(
        row,
        Row::Pick { label, options, .. } if label == "Field 5" && options.len() == 3
    )));
}

#[test]
fn a_save_waits_for_what_was_just_typed_into_the_form() {
    let place = Place::default();
    let mut state = open(WebEngine::Wathaeq, &place);
    state.answered(StudioTopic::Form, StudioView::Form(form()), &place);
    assert!(!state.hold_save(), "nothing is looked at");

    state.act(Act::Field(0), "Sam", &place);
    state.act(Act::Field(0), "Sami", &place);
    state.act(Act::Choice(4), "1", &place);
    assert!(state.hold_save());
    let text = |field: u16, text: &str| {
        Effect::Edit(vec![StudioEdit::FieldText {
            field,
            text: text.to_owned(),
        }])
    };
    assert_eq!(checked(&mut state, 0, 1, None), Vec::new());
    // The save comes after the last text, and only once.
    assert_eq!(checked(&mut state, 0, 2, None), vec![text(0, "Sami")]);
    assert_eq!(
        checked(&mut state, 4, 3, None),
        vec![text(4, "Riyadh"), Effect::Save]
    );
    assert!(!state.hold_save());

    // A file without the text would look saved. So it is not, until that is asked for again.
    state.act(Act::Field(0), "9", &place);
    assert!(state.hold_save());
    let refused = checked(&mut state, 0, 4, Some(FieldFault::Letter));
    assert_eq!(refused, Vec::new());
    assert_eq!(problem(&state), en().studio_save_fault);
    assert_eq!(state.problem(&ar()), Some(ar().studio_save_fault.clone()));
    assert!(!state.hold_save());

    // Nor when the worker has no answer.
    state.act(Act::Field(0), "10", &place);
    assert!(state.hold_save());
    assert_eq!(
        state.failed(StudioTopic::Check(0, 4), WebErrorCode::Trap),
        Vec::new()
    );
    assert!(state.hold_save(), "that was the text before");
    assert_eq!(
        state.failed(StudioTopic::Check(0, 5), WebErrorCode::Trap),
        Vec::new()
    );
    assert_eq!(problem(&state), en().studio_save_fault);
    assert!(!state.hold_save());

    // Clearing the form takes away what the save waited for.
    state.act(Act::Field(0), "11", &place);
    assert!(state.hold_save());
    assert_eq!(
        state.act(Act::ClearForm, "", &place),
        vec![Effect::Edit(vec![StudioEdit::FormClear]), Effect::Save]
    );
    assert_eq!(checked(&mut state, 0, 6, None), Vec::new());
}

#[test]
fn boxes_buttons_and_lists_of_a_form_are_chosen_and_cleared() {
    let place = Place::default();
    let mut state = open(WebEngine::Wathaeq, &place);
    state.answered(StudioTopic::Form, StudioView::Form(form()), &place);
    assert_eq!(
        checks(&state.rows(&place, &en()))
            .iter()
            .map(|(_, label, on)| (label.as_str(), *on))
            .collect::<Vec<_>>(),
        [
            ("Agree", true),
            ("Size 1", true),
            ("Size 2", false),
            ("Sat", false),
            ("Sun", false),
            ("Mon", true),
        ]
    );
    let mark = |field: u16, button| StudioEdit::FieldMark { field, button };
    assert_eq!(
        edit_of(state.act(Act::Mark(1, 0), "", &place)),
        mark(1, None)
    );
    assert_eq!(
        edit_of(state.act(Act::Mark(2, 1), "", &place)),
        mark(2, Some(1))
    );
    assert_eq!(
        state.act(Act::Mark(2, 0), "", &place),
        Vec::new(),
        "one of several buttons stays chosen"
    );
    let choose = |items: &[u16]| StudioEdit::FieldItems {
        field: 3,
        items: items.to_vec(),
    };
    assert_eq!(
        edit_of(state.act(Act::Item(3, 0), "", &place)),
        choose(&[0, 2])
    );
    assert_eq!(edit_of(state.act(Act::Item(3, 2), "", &place)), choose(&[]));
    assert_eq!(
        edit_of(state.act(Act::ClearForm, "", &place)),
        StudioEdit::FormClear
    );

    let locked = Place {
        can_edit: false,
        ..Place::default()
    };
    let rows = state.rows(&locked, &en());
    assert!(notes(&rows).contains(&(en().studio_locked.clone(), true)));
    assert!(fields(&rows).iter().all(|field| field.off));
    assert!(button_of(&rows, Act::ClearForm).off);
}

fn slot(number: u8) -> PageSlotId {
    PageSlotId([number; 16])
}

fn area(from: u32) -> SlotRect {
    SlotRect {
        x0: from,
        y0: 10,
        x1: from + 100,
        y1: 60,
    }
}

#[test]
fn pages_are_cropped_in_percent_and_another_pdf_goes_after_them() {
    let place = Place {
        slot: Some(slot(1)),
        slots: vec![slot(1), slot(2)],
        ..Place::default()
    };
    let mut state = open(WebEngine::Wathaeq, &place);
    state.act(Act::Tab(1), "", &place);
    assert_eq!(state.act(Act::Crop, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_crop_none);
    state.act(Act::Edge(0), "١٠", &place);
    state.act(Act::Edge(3), "5", &place);
    assert_eq!(state.act(Act::Edge(1), "91", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_number_wrong);
    assert_eq!(
        edit_of(state.act(Act::Crop, "", &place)),
        StudioEdit::PagesCrop {
            pages: vec![slot(1)],
            edges: [100, 0, 0, 50],
        }
    );
    state.act(Act::Edge(0), "50", &place);
    state.act(Act::Edge(2), "41", &place);
    assert_eq!(state.act(Act::Crop, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_crop_wrong);
    state.act(Act::Edge(2), "0", &place);
    state.act(Act::AllPages, "", &place);
    assert!(matches!(
        edit_of(state.act(Act::Crop, "", &place)),
        StudioEdit::PagesCrop { pages, .. } if pages == place.slots
    ));

    assert_eq!(state.act(Act::PickPdf, "", &place), vec![Effect::PickPdf]);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    pdf.resize(2 * MAX_IMPORT_CHUNK_BYTES + 5, b' ');
    let effects = state.take_pdf(&pdf);
    let [Effect::Edit(parts)] = effects.as_slice() else {
        panic!("the PDF is sent");
    };
    let mut whole = Vec::new();
    let ends: Vec<(bool, bool)> = parts
        .iter()
        .map(|part| match part {
            StudioEdit::PagesAppend { first, last, bytes } => {
                whole.extend_from_slice(bytes);
                (*first, *last)
            }
            other => panic!("not a part of a PDF: {other:?}"),
        })
        .collect();
    assert_eq!(ends, [(true, false), (false, false), (false, true)]);
    assert_eq!(whole, pdf);
    assert_eq!(state.take_pdf(b"PK\x03\x04"), Vec::new());
    assert_eq!(problem(&state), en().studio_pdf_unread);
    pdf.resize(MAX_IMPORT_BYTES + 1, b' ');
    assert_eq!(state.take_pdf(&pdf), Vec::new());
    assert_eq!(problem(&state), en().studio_pdf_large);
}

#[test]
fn marked_areas_are_removed_in_one_step_and_kept_when_that_fails() {
    let place = Place {
        slot: Some(slot(1)),
        slots: vec![slot(1), slot(2)],
        found: vec![(slot(2), area(0)), (slot(1), area(0)), (slot(2), area(500))],
        ..Place::default()
    };
    let mut state = open(WebEngine::Wathaeq, &place);
    state.answered(StudioTopic::Form, StudioView::Form(form()), &place);
    state.act(Act::Tab(2), "", &place);
    assert_eq!(state.act(Act::Redact, "", &place), Vec::new());
    assert_eq!(problem(&state), en().studio_redact_none);
    state.act(Act::Draw, "", &place);
    assert!(state.is_drawing());
    state.mark(slot(1), area(0));
    state.mark(slot(1), area(0));
    state.mark(
        slot(1),
        SlotRect {
            x0: 5,
            y0: 5,
            x1: 5,
            y1: 90,
        },
    );
    assert_eq!(
        state.marks().len(),
        1,
        "the same area, or none, is not marked"
    );
    state.act(Act::MarkFound, "", &place);
    assert_eq!(state.marks().len(), 3);

    // One edit has the areas of all pages, so that they are removed together or not at all.
    let expected = vec![Effect::Edit(vec![StudioEdit::Redact {
        stamp: 7,
        areas: vec![(slot(1), area(0)), (slot(2), area(0)), (slot(2), area(500))],
    }])];
    assert_eq!(state.act(Act::Redact, "", &place), expected);
    assert!(!state.is_drawing());
    state.refused(WebErrorCode::UnsafeExport);
    assert_eq!(problem(&state), en().studio_redact_unsure);
    assert_eq!(
        state.marks().len(),
        3,
        "nothing was removed, so nothing is lost"
    );

    assert_eq!(state.act(Act::Redact, "", &place), expected);
    state.changed(&place);
    assert!(state.marks().is_empty());

    for number in 0..=MAX_REDACT_AREAS as u32 {
        state.mark(slot(1), area(number * 7));
    }
    assert_eq!(
        state.act(Act::Redact, "", &place),
        Vec::new(),
        "a part of them is not removed on its own"
    );
    assert_eq!(problem(&state), en().studio_too_much);
    assert_eq!(state.marks().len(), MAX_REDACT_AREAS + 1);
    state.act(Act::DropArea(0), "", &place);
    let edit = edit_of(state.act(Act::Redact, "", &place));
    assert!(edit.is_within_limits());
}

#[test]
fn marks_do_not_stay_on_pages_that_show_something_else() {
    let place = Place {
        slot: Some(slot(1)),
        slots: vec![slot(1)],
        ..Place::default()
    };
    let mut state = open(WebEngine::Wathaeq, &place);
    let pages = |state: &mut StudioState, stamp: u64| {
        let view = FormView { stamp, ..form() };
        state.answered(StudioTopic::Form, StudioView::Form(view), &place);
    };
    pages(&mut state, 1);
    state.mark(slot(1), area(0));
    pages(&mut state, 1);
    assert_eq!(state.marks().len(), 1, "the pages are as they were");
    assert_eq!(state.problem(&en()), None);

    // A crop, and an undo of it, both change what the area is on.
    for stamp in [2, 1] {
        pages(&mut state, stamp);
        assert!(state.marks().is_empty());
        assert_eq!(state.chosen_mark(), None);
        assert_eq!(problem(&state), en().studio_marks_dropped);
        assert_eq!(
            state.problem(&ar()),
            Some(ar().studio_marks_dropped.clone())
        );
        state.act(Act::Tab(2), "", &place);
        state.mark(slot(1), area(0));
    }
}

#[test]
fn an_area_is_marked_moved_and_removed_without_drawing() {
    let place = Place {
        slot: Some(slot(1)),
        slots: vec![slot(1), slot(2)],
        ..Place::default()
    };
    let mut state = open(WebEngine::Wathaeq, &place);
    state.answered(StudioTopic::Form, StudioView::Form(form()), &place);
    state.act(Act::Tab(2), "", &place);
    assert!(button_of(&state.rows(&place, &en()), Act::Redact).off);
    assert!(button_of(&state.rows(&Place::default(), &en()), Act::AddArea).off);

    state.act(Act::AddArea, "", &place);
    assert_eq!((state.marks().len(), state.chosen_mark()), (1, Some(0)));
    let sides = |state: &StudioState, place: &Place| -> Vec<String> {
        let rows = state.rows(place, &en());
        (0..4)
            .map(|side| value_of(&rows, Act::AreaSide(side)))
            .collect()
    };
    assert_eq!(sides(&state, &place), ["30", "45", "40", "10"]);
    state.act(Act::AreaSide(0), "١٠", &place);
    state.act(Act::AreaSide(3), "12.5", &place);
    assert_eq!(sides(&state, &place), ["10", "45", "40", "12.5"]);
    assert_eq!(
        state.marks()[0],
        (slot(1), SlotRect::from_unit_f64(0.1, 0.45, 0.5, 0.575))
    );
    // It stays on the page, and it stays an area.
    state.act(Act::AreaSide(0), "95", &place);
    assert_eq!(sides(&state, &place), ["60", "45", "40", "12.5"]);
    for (side, value) in [(2, "0"), (3, "-4"), (1, "abc")] {
        state.act(Act::AreaSide(side), value, &place);
        assert_eq!(problem(&state), en().studio_number_wrong);
        assert_eq!(sides(&state, &place), ["60", "45", "40", "12.5"]);
    }

    // Another one does not hide the one before.
    state.act(Act::AddArea, "", &place);
    state.act(Act::AddArea, "", &place);
    assert_eq!((state.marks().len(), state.chosen_mark()), (3, Some(2)));
    assert_ne!(state.marks()[1], state.marks()[2]);
    let rows = state.rows(&place, &en());
    let names: Vec<String> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Items(items) => Some(items.iter().map(|item| item.label.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(names, ["Area 1", "Area 2", "Area 3"]);
    assert_eq!(button_of(&rows, Act::DropArea(1)).label, en().studio_remove);
    state.act(Act::Area(2), "", &place);
    assert_eq!(state.chosen_mark(), None);
    state.act(Act::Area(1), "", &place);
    state.act(Act::DropArea(0), "", &place);
    assert_eq!((state.marks().len(), state.chosen_mark()), (2, None));

    // Those of another page are not listed on this one, and they are removed with the rest.
    let next = Place {
        slot: Some(slot(2)),
        turned: 90,
        ..place.clone()
    };
    let rows = state.rows(&next, &en());
    assert!(buttons(&rows)
        .iter()
        .all(|button| !matches!(button.act, Act::DropArea(_))));
    state.act(Act::AddArea, "", &next);
    assert_eq!(sides(&state, &next), ["30", "45", "40", "10"]);
    state.act(Act::AreaSide(1), "20", &next);
    assert_eq!(
        state.marks()[2],
        (slot(2), unturned([0.3, 0.2, 0.7, 0.3], 90)),
        "the sides are those of the page as it is seen"
    );
    let areas = state.marks().to_vec();
    assert_eq!(
        edit_of(state.act(Act::Redact, "", &next)),
        StudioEdit::Redact { stamp: 7, areas }
    );
    state.act(Act::DropMarks, "", &next);
    assert!(state.marks().is_empty());
}

#[test]
fn an_area_drawn_on_a_turned_page_is_the_same_area_of_the_page() {
    let area = SlotRect::from_unit_f64(0.1, 0.2, 0.35, 0.9);
    for turned in [0, 90, 180, 270, 450] {
        let (x0, y0, x1, y1) = area.rotated_unit(turned);
        // It may be drawn from any corner.
        for drawn in [[x0, y0, x1, y1], [x1, y1, x0, y0], [x1, y0, x0, y1]] {
            let back = unturned(drawn, turned);
            for (is, was) in [
                (back.x0, area.x0),
                (back.y0, area.y0),
                (back.x1, area.x1),
                (back.y1, area.y1),
            ] {
                assert!(is.abs_diff(was) <= 1, "{turned}: {back:?} is not {area:?}");
            }
        }
    }
}

#[test]
fn another_document_starts_with_an_empty_panel() {
    let place = Place::default();
    let mut state = open(WebEngine::Nosos, &place);
    state.answered(
        StudioTopic::Recipients,
        StudioView::Merge {
            columns: strings(&["Name"]),
            rows: 1,
            used: Vec::new(),
        },
        &place,
    );
    assert!(format!("{:?}", state.rows(&place, &en())).contains("Name"));
    state.show(WebEngine::Wathaeq, &place);
    state.show(WebEngine::Nosos, &place);
    let rows = state.rows(&place, &en());
    assert!(notes(&rows).contains(&(en().studio_list_hint.clone(), false)));
    state.reset();
    assert!(!state.is_open());
    assert_eq!(state.rows(&place, &en()), Vec::new());
}

#[test]
fn every_text_of_the_panels_is_filled_in_for_both_languages() {
    let place = Place {
        slot: Some(slot(1)),
        ..Place::default()
    };
    for (engine, topic, view) in [
        (
            WebEngine::Nosos,
            StudioTopic::Recipients,
            StudioView::Merge {
                columns: strings(&["Name"]),
                rows: 2,
                used: strings(&["Name", "Other"]),
            },
        ),
        (
            WebEngine::Jadawel,
            StudioTopic::Pivot,
            pivot(Some(PivotLayout {
                rows: vec![0],
                columns: vec![1],
                filters: vec![PivotFilter {
                    field: 0,
                    keep: Vec::new(),
                }],
                values: vec![(2, Summary::Sum)],
            })),
        ),
        (WebEngine::Shara2e7, StudioTopic::Designs, designs()),
        (WebEngine::Rosoom, StudioTopic::Layers(0), layers(0)),
        (
            WebEngine::Wathaeq,
            StudioTopic::Form,
            StudioView::Form(form()),
        ),
    ] {
        let mut state = open(engine, &place);
        state.answered(topic, view, &place);
        for tab in 0..3 {
            state.act(Act::Tab(tab), "", &place);
            let (english, arabic) = (state.rows(&place, &en()), state.rows(&place, &ar()));
            assert_eq!(english.len(), arabic.len());
            assert_ne!(english, arabic);
            for rows in [&english, &arabic] {
                // No hole is left in a sentence, and no button is without a name.
                assert!(notes(rows).iter().all(|(text, _)| !text.contains('{')));
                for button in buttons(rows) {
                    assert!(!button.label.is_empty() && !button.label.contains('{'));
                }
                for field in fields(rows) {
                    assert!(!field.label.is_empty() && !field.label.contains('{'));
                }
            }
        }
    }
}

/// Answer the request that is held back with this reply.
fn answer(rig: &mut Rig, reply: Reply, arrived: Arrived) {
    let Some(HostAction::Post {
        generation, header, ..
    }) = rig.held.pop_front()
    else {
        panic!("a request is on its way");
    };
    let request = Envelope::<Request>::decode(&header).unwrap();
    let reply = request.head().with(reply).encode().unwrap();
    let payload = match arrived {
        Arrived::Bytes(len) => Some(Payload::Bytes(vec![7; len as usize])),
        _ => None,
    };
    let actions = rig.sup.reply(generation, &reply, arrived);
    rig.run_with(actions, payload);
}

fn ask(rig: &mut Rig, ask: StudioAsk, list: Option<&[u8]>) {
    let list: Option<Rc<[u8]>> = list.map(Rc::from);
    let actions = rig.sup.studio_ask(ask, list).expect("the ask is taken");
    rig.run(actions);
}

#[test]
fn answers_of_the_worker_come_back_to_the_panel_that_asked() {
    let mut rig = Rig::ready();
    assert_eq!(
        rig.sup.studio_ask(StudioAsk::Form, None),
        Err(WebErrorCode::Conflict),
        "a letter has no form"
    );
    rig.hold = true;
    ask(&mut rig, StudioAsk::Merge, None);
    let view = StudioView::Merge {
        columns: Vec::new(),
        rows: 0,
        used: strings(&["Name"]),
    };
    answer(&mut rig, Reply::Studio(view.clone()), Arrived::None);
    let [HostAction::Studio {
        topic: StudioTopic::Merge,
        view: got,
        ..
    }] = rig.studio.as_slice()
    else {
        panic!("the panel is told: {:?}", rig.studio);
    };
    assert_eq!(**got, view);

    ask(
        &mut rig,
        StudioAsk::Letters {
            first: 0,
            count: 1,
            arabic: false,
        },
        None,
    );
    answer(&mut rig, Reply::Bytes { len: 9 }, Arrived::Bytes(9));
    assert_eq!(rig.letters, vec![vec![7; 9]]);
    assert!(rig.exported.is_empty(), "letters are not the document");
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // The test worker has no panels, and that only concerns the panel.
    rig.release();
    rig.studio.clear();
    ask(&mut rig, StudioAsk::Merge, None);
    assert!(matches!(
        rig.studio.as_slice(),
        [HostAction::StudioFailed {
            topic: StudioTopic::Merge,
            ..
        }]
    ));
    assert_eq!(rig.sup.stage(), Stage::Ready);
}

#[test]
fn a_recipient_list_is_given_to_a_new_worker_and_forgotten_when_refused() {
    let sent = |rig: &Rig| {
        let lists = rig.posts.iter().filter(|(request, attached)| {
            let is_list = matches!(request, Request::Studio(StudioAsk::Recipients { .. }));
            assert!(!is_list || *attached, "a list is sent with its bytes");
            is_list
        });
        lists.count()
    };
    let list: &[u8] = b"Name\nReem\n";
    let recipients = StudioAsk::Recipients {
        tabs: false,
        len: 0,
    };

    let mut rig = Rig::ready();
    assert_eq!(
        rig.sup.studio_ask(recipients.clone(), None),
        Err(WebErrorCode::BadFrame)
    );
    rig.hold = true;
    ask(&mut rig, recipients.clone(), Some(list));
    let Some(HostAction::Post {
        header, attachment, ..
    }) = rig.held.front()
    else {
        panic!("the list is sent");
    };
    assert_eq!(attachment.as_deref(), Some(list));
    assert_eq!(
        Envelope::<Request>::decode(header).unwrap().body,
        Request::Studio(StudioAsk::Recipients {
            tabs: false,
            len: list.len() as u32,
        })
    );
    let view = StudioView::Merge {
        columns: strings(&["Name"]),
        rows: 1,
        used: Vec::new(),
    };
    answer(&mut rig, Reply::Studio(view), Arrived::None);
    rig.hold = false;
    rig.posts.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(sent(&rig), 1, "the new worker gets the list again");

    // The test worker refused it just now, so it is not sent a third time.
    rig.posts.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(sent(&rig), 0);
}

#[test]
fn a_list_that_is_refused_does_not_take_away_the_one_before() {
    let recipients = StudioAsk::Recipients {
        tabs: false,
        len: 0,
    };
    let (good, bad): (&[u8], &[u8]) = (b"Name\nReem\n", b"Name\nSami\nLaila\n");
    let mut rig = Rig::ready();
    rig.hold = true;
    ask(&mut rig, recipients.clone(), Some(good));
    let view = StudioView::Merge {
        columns: strings(&["Name"]),
        rows: 1,
        used: Vec::new(),
    };
    answer(&mut rig, Reply::Studio(view), Arrived::None);
    ask(&mut rig, recipients, Some(bad));
    let refused = Reply::Failed {
        code: WebErrorCode::BadFrame,
        retryable: false,
    };
    answer(&mut rig, refused, Arrived::None);
    assert!(matches!(
        rig.studio.last(),
        Some(HostAction::StudioFailed {
            topic: StudioTopic::Recipients,
            code: WebErrorCode::BadFrame,
        })
    ));
    rig.hold = false;
    rig.posts.clear();
    rig.fault(Fault::WorkerError);
    let sent: Vec<u32> = rig
        .posts
        .iter()
        .filter_map(|(request, _)| match request {
            Request::Studio(StudioAsk::Recipients { len, .. }) => Some(*len),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [good.len() as u32],
        "the new worker has the same list"
    );
}

#[test]
fn a_panel_does_not_wait_for_a_worker_that_stopped() {
    let mut rig = Rig::ready();
    rig.hold = true;
    ask(&mut rig, StudioAsk::Merge, None);
    rig.held.clear();
    rig.hold = false;
    rig.fault(Fault::WorkerError);
    assert_eq!(
        rig.studio.first(),
        Some(&HostAction::StudioFailed {
            topic: StudioTopic::Merge,
            code: WebErrorCode::Trap,
        })
    );
    assert_eq!(rig.sup.stage(), Stage::Ready);
}

#[test]
fn a_refused_change_is_told_to_the_panel_and_not_to_the_whole_page() {
    let mut rig = Rig::ready();
    // A letter has no form, so this is not even sent.
    let foreign = Command::Studio(StudioEdit::FormClear);
    assert!(rig.sup.edit(foreign).is_err());
    rig.edit(insert(0, "abc"));
    assert!(rig.studio.is_empty());

    let mut rig = Rig::new(WebEngine::Wathaeq);
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    let revision = rig.sup.fingerprint();
    rig.edit(Command::Studio(StudioEdit::FormClear));
    assert!(matches!(
        rig.studio.as_slice(),
        [HostAction::StudioRefused(_)]
    ));
    assert_eq!(rig.rejected, Vec::new());
    assert_eq!(rig.sup.fingerprint(), revision, "the document is as it was");
    assert_eq!(rig.sup.stage(), Stage::Ready);

    rig.studio.clear();
    rig.hold = true;
    rig.edit(Command::Studio(StudioEdit::FormClear));
    let unchanged = Reply::Failed {
        code: WebErrorCode::Unchanged,
        retryable: false,
    };
    answer(&mut rig, unchanged, Arrived::None);
    assert_eq!(rig.studio, vec![HostAction::StudioUnchanged]);
}
