//! Every app: create, read, search, change, style and undo, on real files (`S09-08`).
mod support;

use maktab_agent::EngineDispatcher;
use maktab_protocol::{
    agents::{
        AgentErrorCode, ChangeEffect, ContentMutation, DocumentEngine, EngineEdit, RevertStep,
        StylePatch,
    },
    AppType,
};
use serde_json::{from_value, json, to_value, Value};
use support::{id_of, main_part, read, sample, small_change, small_style, APPS};

fn change(app: AppType, bytes: &[u8], change: &Value) -> EngineEdit {
    let typed: ContentMutation = from_value(change.clone()).unwrap();
    typed.validate().unwrap();
    match EngineDispatcher.change(app, bytes, &typed) {
        Ok(edit) => edit,
        Err(error) => panic!("{change}: {error:?}"),
    }
}

fn undo(app: AppType, edit: &EngineEdit) -> Vec<u8> {
    let steps: Vec<RevertStep> = edit
        .changes
        .iter()
        .rev()
        .map(|change| RevertStep {
            refers_to_lsn: 0,
            target: change.target.clone(),
            span: change.span,
            effect: change.effect,
            before: change.before.clone(),
            shifts: Vec::new(),
        })
        .collect();
    EngineDispatcher.revert(app, &edit.bytes, &steps).unwrap()
}

fn same_places(app: AppType, left: &[u8], right: &[u8]) -> bool {
    let units = |bytes: &[u8]| EngineDispatcher.units(app, bytes).unwrap().unwrap();
    units(left) == units(right)
}

fn texts(app: AppType, bytes: &[u8]) -> Vec<String> {
    let items = read(app, bytes, main_part(app));
    items.into_iter().map(|item| item.text).collect()
}

#[test]
fn new_files_open_with_each_app() {
    let docx = nosos_core::parse(&sample(AppType::Nosos)).unwrap();
    assert!(!docx.blocks.is_empty());

    let limits = jadawel_core::SecurityLimits::default();
    let xlsx = sample(AppType::Jadawel);
    let xlsx = jadawel_core::parse_bytes(&xlsx, Some("a.xlsx"), &limits).unwrap();
    assert_eq!(xlsx.sheets[0].name, "المبيعات");

    assert!(shara2e7_core::open(&sample(AppType::Shara2e7)).is_ok());

    let drawio = sample(AppType::Rosoom);
    let drawio = rosoom_core::edit::DiagramSession::from_drawio(&drawio).unwrap();
    assert_eq!(drawio.pages().len(), 1);

    let limits = wathaeq_core::Limits::default();
    let pdf = wathaeq_core::EditSession::open(sample(AppType::Wathaeq), limits).unwrap();
    assert_eq!(pdf.page_count(), 3);
}

#[test]
fn an_empty_seed_still_makes_a_document() {
    for app in ["nosos", "jadawel", "shara2e7", "rosoom", "wathaeq"] {
        let seed = from_value(json!({ "engine": app })).unwrap();
        assert!(EngineDispatcher.create(&seed).is_ok(), "{app}");
    }
}

#[test]
fn outlines_and_parts_show_what_the_seed_said() {
    let kinds = |app: AppType| -> Vec<String> {
        let items = EngineDispatcher.outline(app, &sample(app)).unwrap();
        items.into_iter().map(|item| item.kind).collect()
    };
    assert_eq!(kinds(AppType::Nosos)[..2], ["heading", "paragraph"]);
    assert!(kinds(AppType::Nosos).contains(&"table".to_owned()));
    assert_eq!(kinds(AppType::Jadawel)[0], "sheet");
    assert_eq!(kinds(AppType::Shara2e7), ["slide", "slide"]);
    assert_eq!(kinds(AppType::Rosoom), ["page"]);
    assert_eq!(kinds(AppType::Wathaeq), ["page", "page", "page"]);

    for (app, text) in [
        (AppType::Nosos, "Tea"),
        (AppType::Jadawel, "42.5"),
        (AppType::Shara2e7, "Box"),
        (AppType::Rosoom, "next"),
        (AppType::Wathaeq, "Check this"),
    ] {
        let texts = texts(app, &sample(app));
        assert!(texts.iter().any(|found| found == text), "{app:?} {texts:?}");
    }

    // Parts that aren't there are empty or refused, never a crash.
    let far = json!({ "kind": "blocks", "start_block": 900, "end_block": 901 });
    assert!(read(AppType::Nosos, &sample(AppType::Nosos), far).is_empty());
}

#[test]
fn search_ignores_arabic_marks_and_latin_case() {
    for app in APPS {
        let bytes = sample(app);
        let hits = EngineDispatcher.search(app, &bytes, "تقرير", 10).unwrap();
        assert_eq!(hits.len(), 1, "{app:?}");
        // The marks stay in what is shown.
        assert!(hits[0].snippet.contains("تَقْرِير"), "{app:?}");
        assert!(hits[0].start_char < hits[0].end_char);
        let nothing = EngineDispatcher.search(app, &bytes, "missing words", 10);
        assert!(nothing.unwrap().is_empty());
    }
    let bytes = sample(AppType::Nosos);
    let hits = EngineDispatcher.search(AppType::Nosos, &bytes, "REVENUE", 10);
    assert_eq!(hits.unwrap()[0].target.to_string(), "block/2");
    let one = EngineDispatcher.search(AppType::Nosos, &bytes, "e", 1);
    assert_eq!(one.unwrap().len(), 1);
}

#[test]
fn a_change_is_in_the_new_file_and_can_be_undone() {
    for app in APPS {
        let bytes = sample(app);
        let (edit, text) = small_change(app, &bytes);
        let edit = change(app, &bytes, &edit);
        let after = texts(app, &edit.bytes);
        assert!(after.iter().any(|found| found == text), "{app:?} {after:?}");
        assert!(!same_places(app, &bytes, &edit.bytes), "{app:?}");
        assert!(same_places(app, &bytes, &undo(app, &edit)), "{app:?}");
    }
}

#[test]
fn a_style_keeps_the_text_and_tells_the_old_look() {
    for app in APPS {
        let bytes = sample(app);
        let (style, field) = small_style(app, &bytes);
        let style: StylePatch = from_value(style).unwrap();
        let edit = EngineDispatcher.style(app, &bytes, &style).unwrap();
        assert_eq!(texts(app, &bytes), texts(app, &edit.bytes), "{app:?}");
        assert!(!same_places(app, &bytes, &edit.bytes), "{app:?}");
        let old = to_value(edit.before_style.as_ref().unwrap()).unwrap();
        assert!(old.get(field).is_some(), "{app:?} {old}");
        assert_eq!(old["target"], to_value(&style).unwrap()["target"]);
        assert!(same_places(app, &bytes, &undo(app, &edit)), "{app:?}");
    }
    let diagram = sample(AppType::Rosoom);
    let edge_style: StylePatch = from_value(json!({
        "engine": "rosoom",
        "target": {
            "kind": "edge", "page_index": 0, "edge_id": id_of(AppType::Rosoom, &diagram, "next")
        },
        "stroke_color_hex": "#336699", "dashed": true
    }))
    .unwrap();
    let styled_edge = EngineDispatcher
        .style(AppType::Rosoom, &diagram, &edge_style)
        .unwrap();
    assert!(same_places(
        AppType::Rosoom,
        &diagram,
        &undo(AppType::Rosoom, &styled_edge)
    ));
    let dashed_node: StylePatch = from_value(json!({
        "engine": "rosoom",
        "target": {
            "kind": "node", "page_index": 0, "node_id": id_of(AppType::Rosoom, &diagram, "Start")
        },
        "dashed": true
    }))
    .unwrap();
    assert_eq!(
        EngineDispatcher
            .style(AppType::Rosoom, &diagram, &dashed_node)
            .err()
            .map(|error| error.code),
        Some(AgentErrorCode::InvalidRequest)
    );
}

/// Every other edit an agent can make, on the sample.
fn more_changes(app: AppType, bytes: &[u8]) -> Vec<Value> {
    let edits = match app {
        AppType::Nosos => vec![
            json!({ "op": "insert_paragraph", "index": 1, "text": "Two\nlines" }),
            json!({ "op": "insert_paragraph", "index": 0, "text": "عنوان", "heading_level": 2 }),
            json!({ "op": "delete_paragraph", "block_index": 1 }),
            json!({
                "op": "replace_span", "block_index": 2,
                "start_char": 0, "end_char": 7, "new_text": "Income"
            }),
            json!({ "op": "insert_table", "index": 1, "rows": [["a", "b"], ["c", "d"]] }),
            json!({ "op": "set_table_cell", "table_index": 0, "row": 1, "col": 1, "text": "55" }),
        ],
        AppType::Jadawel => vec![
            json!({
                "op": "set_cells", "sheet": "المبيعات", "edits": [
                    { "row": 5, "col": 0, "value": { "type": "text", "value": "مجموع" } },
                    { "row": 5, "col": 1, "value": { "type": "formula", "value": "=B4*2" } },
                    { "row": 0, "col": 1, "value": { "type": "empty" } }
                ]
            }),
            json!({
                "op": "clear_range", "sheet": "المبيعات",
                "start_row": 1, "start_col": 0, "end_row": 2, "end_col": 1
            }),
            json!({ "op": "insert_rows", "sheet": "المبيعات", "at_row": 1, "count": 2 }),
            json!({ "op": "delete_rows", "sheet": "المبيعات", "at_row": 0, "count": 1 }),
            json!({ "op": "insert_cols", "sheet": "المبيعات", "at_col": 0, "count": 1 }),
            json!({ "op": "delete_cols", "sheet": "المبيعات", "at_col": 0, "count": 1 }),
            json!({ "op": "add_sheet", "name": "Plan", "rtl": false }),
            json!({ "op": "rename_sheet", "old_name": "المبيعات", "new_name": "Sales" }),
        ],
        AppType::Shara2e7 => {
            let shape = id_of(app, bytes, "Box");
            vec![
                json!({
                    "op": "add_slide", "index": 1, "layout": "title_and_content",
                    "title": "Middle", "body": "One\nTwo", "notes": "Slow down"
                }),
                json!({ "op": "delete_slide", "slide_index": 0 }),
                json!({ "op": "move_slide", "from_index": 0, "to_index": 1 }),
                json!({
                    "op": "add_shape", "slide_index": 0, "kind": "ellipse",
                    "x_pt": 20, "y_pt": 20, "width_pt": 60, "height_pt": 60, "text": "Dot"
                }),
                json!({
                    "op": "move_resize_shape", "slide_index": 1, "shape_id": shape,
                    "x_pt": 10, "y_pt": 300, "width_pt": 120, "height_pt": 40
                }),
                json!({ "op": "delete_shape", "slide_index": 1, "shape_id": shape }),
                json!({ "op": "set_speaker_notes", "slide_index": 0, "notes": "Smile" }),
            ]
        }
        AppType::Rosoom => {
            let (start, end) = (id_of(app, bytes, "Start"), id_of(app, bytes, "تَقْرِير نهائي"));
            let edge = id_of(app, bytes, "next");
            vec![
                json!({ "op": "add_page", "name": "Second" }),
                json!({
                    "op": "add_node", "page_index": 0, "kind": "diamond",
                    "x": 200, "y": 300, "width": 100, "height": 100, "label": "?"
                }),
                json!({
                    "op": "move_resize_node", "page_index": 0, "node_id": start,
                    "x": 60, "y": 90, "width": 200, "height": 80
                }),
                json!({ "op": "delete_node", "page_index": 0, "node_id": start }),
                json!({
                    "op": "connect_nodes", "page_index": 0,
                    "from_node": end, "to_node": start, "label": "back", "route": "straight"
                }),
                json!({
                    "op": "update_edge_label", "page_index": 0, "edge_id": edge, "label": "then"
                }),
                json!({ "op": "delete_edge", "page_index": 0, "edge_id": edge }),
            ]
        }
        AppType::Wathaeq => vec![
            json!({ "op": "rotate_page", "page_index": 0, "degrees_cw": 90 }),
            json!({ "op": "rotate_page", "page_index": 1, "degrees_cw": -90 }),
            json!({ "op": "reorder_pages", "new_order": [2, 0, 1] }),
            json!({
                "op": "propose_redaction_mark", "page_index": 0, "bbox": [100, 300, 260, 330]
            }),
        ],
    };
    let engine = maktab_protocol::agents::app_code(app);
    edits
        .into_iter()
        .map(|mut edit| {
            edit["engine"] = engine.into();
            edit
        })
        .collect()
}

#[test]
fn every_edit_can_be_undone() {
    for app in APPS {
        let bytes = sample(app);
        for edit in more_changes(app, &bytes) {
            let done = change(app, &bytes, &edit);
            assert!(!same_places(app, &bytes, &done.bytes), "{edit}");
            for change in &done.changes {
                let is_changed = change.effect == ChangeEffect::Changed;
                assert!(
                    change.before.is_some() || !change.shifts.is_empty(),
                    "{edit}"
                );
                assert!(!is_changed || change.before.is_some(), "{edit}");
            }
            assert!(same_places(app, &bytes, &undo(app, &done)), "{edit}");
        }
    }
}

#[test]
fn a_redaction_proposal_removes_nothing_and_says_what_it_is() {
    let bytes = sample(AppType::Wathaeq);
    let edit = json!({
        "engine": "wathaeq", "op": "propose_redaction_mark",
        "page_index": 0, "bbox": [100, 90, 320, 130]
    });
    let after = change(AppType::Wathaeq, &bytes, &edit).bytes;
    let texts = texts(AppType::Wathaeq, &after);
    assert!(texts.iter().any(|text| text == "Check this"));
    assert!(texts.iter().any(|text| text.contains("Proposed redaction")));
    // Pages and other marks are where they were.
    assert_eq!(
        read(AppType::Wathaeq, &after, main_part(AppType::Wathaeq)).len(),
        read(AppType::Wathaeq, &bytes, main_part(AppType::Wathaeq)).len() + 1,
    );
}

#[test]
fn bad_requests_and_damaged_files_are_refused() {
    let code = |app: AppType, bytes: &[u8], edit: Value| {
        let edit: ContentMutation = from_value(edit).unwrap();
        let answer = EngineDispatcher.change(app, bytes, &edit);
        answer.err().map(|error| error.code)
    };
    for app in APPS {
        let bytes = sample(app);
        let (edit, _) = small_change(app, &bytes);
        for damaged in [&b""[..], b"not a document"] {
            assert!(code(app, damaged, edit.clone()).is_some(), "{app:?}");
            assert!(EngineDispatcher.outline(app, damaged).is_err(), "{app:?}");
        }
        // Office files end with their list of parts, so half a file is never enough.
        let is_office = matches!(app, AppType::Nosos | AppType::Jadawel | AppType::Shara2e7);
        let half = &bytes[..bytes.len() / 2];
        assert!(
            !is_office || EngineDispatcher.outline(app, half).is_err(),
            "{app:?}"
        );
        // A change for one app never reaches the file of another one.
        let other = if app == AppType::Nosos {
            AppType::Wathaeq
        } else {
            AppType::Nosos
        };
        let wrong = small_change(other, &sample(other)).0;
        assert_eq!(
            code(app, &bytes, wrong),
            Some(AgentErrorCode::InvalidRequest)
        );
    }
    let bytes = sample(AppType::Nosos);
    let far = json!({ "engine": "nosos", "op": "delete_paragraph", "block_index": 900 });
    assert_eq!(
        code(AppType::Nosos, &bytes, far),
        Some(AgentErrorCode::NotFound)
    );
    let stale = json!({
        "engine": "nosos", "op": "replace_paragraph_text", "block_index": 2,
        "expected_snippet": "words that are not there", "new_text": "x"
    });
    let stale = code(AppType::Nosos, &bytes, stale);
    assert_eq!(stale, Some(AgentErrorCode::InvalidRequest));
}
