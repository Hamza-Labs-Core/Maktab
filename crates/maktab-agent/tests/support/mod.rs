//! One small sample document for each app.
#![allow(dead_code)]
use maktab_agent::EngineDispatcher;
use maktab_protocol::{
    agents::{DocumentEngine, DocumentItem, PartRange},
    AppType,
};
use serde_json::{from_value, json, Value};

pub const APPS: [AppType; 5] = [
    AppType::Nosos,
    AppType::Jadawel,
    AppType::Shara2e7,
    AppType::Rosoom,
    AppType::Wathaeq,
];

/// The content of the sample. Each one has the word `تقرير` with vowel marks in it.
pub fn seed(app: AppType) -> Value {
    match app {
        AppType::Nosos => json!({
            "engine": "nosos",
            "paragraphs": [
                { "text": "خطة العمل", "heading_level": 1 },
                { "text": "هذا تَقْرِير المبيعات للربع الأول" },
                { "text": "Revenue grew by 12 percent." },
                { "text": "Costs stayed the same." }
            ],
            "tables": [{ "rows": [["Item", "Amount"], ["Tea", "40"]] }]
        }),
        AppType::Jadawel => json!({
            "engine": "jadawel",
            "sheets": [{
                "name": "المبيعات",
                "rtl": true,
                "cells": [
                    [0, 0, { "type": "text", "value": "تَقْرِير الشهر" }],
                    [0, 1, { "type": "text", "value": "Total" }],
                    [1, 0, { "type": "text", "value": "يناير" }],
                    [1, 1, { "type": "number", "value": 40 }],
                    [2, 0, { "type": "text", "value": "فبراير" }],
                    [2, 1, { "type": "number", "value": 2.5 }],
                    [3, 1, { "type": "formula", "value": "=SUM(B2:B3)" }]
                ]
            }]
        }),
        AppType::Shara2e7 => json!({
            "engine": "shara2e7",
            "slides": [
                {
                    "layout": "title_and_content",
                    "title": "Plan",
                    "body_lines": ["First step", "Second step"],
                    "notes": "Say hello"
                },
                {
                    "layout": "title_only",
                    "title": "تَقْرِير النتائج",
                    "shapes": [{
                        "kind": "rectangle",
                        "x_pt": 100, "y_pt": 220, "width_pt": 200, "height_pt": 80,
                        "text": "Box"
                    }]
                }
            ]
        }),
        AppType::Rosoom => json!({
            "engine": "rosoom",
            "pages": [{
                "name": "المسار",
                "width": 1200, "height": 800,
                "nodes": [
                    { "kind": "rectangle", "x": 40, "y": 40, "width": 160, "height": 60,
                      "label": "Start" },
                    { "kind": "ellipse", "x": 400, "y": 40, "width": 160, "height": 60,
                      "label": "تَقْرِير نهائي" }
                ],
                "edges": [{ "from_node": 0, "to_node": 1, "label": "next" }]
            }]
        }),
        AppType::Wathaeq => json!({
            "engine": "wathaeq",
            "pages": [
                {
                    "width_pt": 595, "height_pt": 842,
                    "annotations": [
                        { "kind": "note", "bbox": [50, 50, 70, 70],
                          "contents": "راجع تَقْرِير الأرقام" },
                        { "kind": "highlight", "bbox": [100, 100, 300, 120],
                          "contents": "Check this" }
                    ]
                },
                { "width_pt": 842, "height_pt": 595 },
                { "width_pt": 300, "height_pt": 300 }
            ]
        }),
    }
}

pub fn sample(app: AppType) -> Vec<u8> {
    let seed = from_value(seed(app)).unwrap();
    EngineDispatcher.create(&seed).unwrap()
}

/// The part of the sample with most of its content.
pub fn main_part(app: AppType) -> Value {
    match app {
        AppType::Nosos => json!({ "kind": "blocks", "start_block": 0, "end_block": 99 }),
        AppType::Jadawel => json!({
            "kind": "cells", "sheet": "المبيعات",
            "start_row": 0, "start_col": 0, "end_row": 99, "end_col": 9
        }),
        AppType::Shara2e7 => json!({ "kind": "slide", "slide_index": 1 }),
        AppType::Rosoom | AppType::Wathaeq => json!({ "kind": "page", "page_index": 0 }),
    }
}

pub fn read(app: AppType, bytes: &[u8], part: Value) -> Vec<DocumentItem> {
    let part: PartRange = from_value(part).unwrap();
    EngineDispatcher.read(app, bytes, &part).unwrap()
}

/// The id of the shape, node or connector with this text.
pub fn id_of(app: AppType, bytes: &[u8], text: &str) -> u64 {
    let items = read(app, bytes, main_part(app));
    let item = items.iter().find(|item| item.text == text);
    item.and_then(|item| item.id).unwrap()
}

/// One content edit of the sample, with the text it leaves behind.
pub fn small_change(app: AppType, bytes: &[u8]) -> (Value, &'static str) {
    match app {
        AppType::Nosos => (
            json!({
                "engine": "nosos", "op": "replace_paragraph_text", "block_index": 2,
                "expected_snippet": "12 percent", "new_text": "Revenue grew by 15 percent."
            }),
            "Revenue grew by 15 percent.",
        ),
        AppType::Jadawel => (
            json!({
                "engine": "jadawel", "op": "set_cells", "sheet": "المبيعات",
                "edits": [{ "row": 1, "col": 1, "value": { "type": "number", "value": 60 } }]
            }),
            // The formula follows the new number.
            "62.5",
        ),
        AppType::Shara2e7 => (
            json!({
                "engine": "shara2e7", "op": "update_shape_text", "slide_index": 1,
                "shape_id": id_of(app, bytes, "Box"), "text": "New box"
            }),
            "New box",
        ),
        AppType::Rosoom => (
            json!({
                "engine": "rosoom", "op": "update_node_label", "page_index": 0,
                "node_id": id_of(app, bytes, "Start"), "label": "Begin"
            }),
            "Begin",
        ),
        AppType::Wathaeq => (
            json!({
                "engine": "wathaeq", "op": "add_markup_annotation", "page_index": 0,
                "kind": "rectangle", "bbox": [80, 200, 260, 260], "contents": "Look here"
            }),
            "Look here",
        ),
    }
}

/// One style change of the sample, with a field of the old style.
pub fn small_style(app: AppType, bytes: &[u8]) -> (Value, &'static str) {
    match app {
        AppType::Nosos => (
            json!({
                "engine": "nosos",
                "target": { "kind": "paragraph_range", "start_block": 2, "end_block": 3 },
                "bold": true, "text_color_hex": "#1A5FB4", "alignment": "center"
            }),
            "bold",
        ),
        AppType::Jadawel => (
            json!({
                "engine": "jadawel",
                "target": {
                    "kind": "cell_range", "sheet": "المبيعات",
                    "start_row": 0, "start_col": 0, "end_row": 0, "end_col": 1
                },
                "bold": true, "fill_color_hex": "#FFE8A0"
            }),
            "bold",
        ),
        AppType::Shara2e7 => (
            json!({
                "engine": "shara2e7",
                "target": {
                    "kind": "shape", "slide_index": 1, "shape_id": id_of(app, bytes, "Box")
                },
                "fill_color_hex": "#336699", "bold": true
            }),
            "fill_color_hex",
        ),
        AppType::Rosoom => (
            json!({
                "engine": "rosoom",
                "target": {
                    "kind": "node", "page_index": 0, "node_id": id_of(app, bytes, "Start")
                },
                "fill_color_hex": "#336699", "rounded": true
            }),
            "fill_color_hex",
        ),
        AppType::Wathaeq => (
            json!({
                "engine": "wathaeq",
                "target": { "kind": "annotation", "page_index": 0, "annotation_id": 1 },
                "color_hex": "#2EC27E"
            }),
            "color_hex",
        ),
    }
}
