//! Allowlist-based, fail-closed template sanitizer (S06-03).
//!
//! Implements Word's "Inspect Document / Remove personal information" discipline across the
//! five Maktab engine models (`Nosos`, `Jadawel`, `Wathaeq`, `Rosoom`, `Shara2e7`).
//!
//! * Every sanitized output is rebuilt from an explicit per-engine allowlist — never a
//!   blocklist.
//! * Strips comments, tracked changes & revisions, author / `lastModifiedBy` / core & app
//!   properties, digital signatures, external links/references, hidden content (including
//!   blocks without an explicit `"visibility": "visible"` marker), custom XML, personal
//!   information, source ACLs and revision history.
//! * Handles both real OOXML ZIP packages (`.docx` for Nosos, `.xlsx` for Jadawel, `.pptx`
//!   for Shara2e7) and structured Maktab JSON models (for all five engines plus
//!   `ProjectionDocument`).
//! * Fails closed (`DriveErrorCode::InvalidInput`) on `ItemKind::File`, `ItemKind::Folder`,
//!   corrupt archives, raw binary formats without a verified sanitizer, or non-object JSON.

use crate::drive::indexer::{BlockVisibility, ExtractableBlock, ProjectionDocument};
use crate::drive::DriveError;
use maktab_protocol::drive::{BlobPurpose, DriveErrorCode, ItemId, ItemKind};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const ZIP_LOCAL_SIG: &[u8; 4] = b"PK\x03\x04";
const ZIP_CENTRAL_SIG: &[u8; 4] = b"PK\x01\x02";
const ZIP_EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
const MAX_ZIP_ENTRIES: usize = 512;
const MAX_ZIP_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: usize = 32 * 1024 * 1024;

fn invalid() -> DriveError {
    DriveError::new(DriveErrorCode::InvalidInput)
}

/// Sanitize a single version blob for template publishing, preview or instantiation.
///
/// Fails closed on unsupported item kinds (`File`, `Folder`), corrupt archives, or any
/// format that cannot be parsed and rebuilt strictly from an engine allowlist.
pub fn sanitize_template_blob(
    kind: ItemKind,
    purpose: BlobPurpose,
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Result<Vec<u8>, DriveError> {
    if !is_supported_template_kind(kind) {
        return Err(invalid());
    }
    if purpose == BlobPurpose::Projection {
        return sanitize_projection_json(kind, raw, fresh_doc_id, fresh_crdt_id);
    }
    sanitize_template_bytes(kind, raw, fresh_doc_id, fresh_crdt_id)
}

/// Allowlist-sanitize a template payload for `kind` (`Nosos`, `Jadawel`, `Wathaeq`, `Rosoom`,
/// or `Shara2e7`).
///
/// Refuses non-JSON raw bytes unless they form a strictly valid OOXML ZIP package for
/// `Nosos` (`.docx`), `Jadawel` (`.xlsx`), or `Shara2e7` (`.pptx`).
pub fn sanitize_template_bytes(
    kind: ItemKind,
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Result<Vec<u8>, DriveError> {
    if !is_supported_template_kind(kind) || raw.is_empty() {
        return Err(invalid());
    }
    if raw.starts_with(ZIP_LOCAL_SIG) {
        return match kind {
            ItemKind::Nosos | ItemKind::Jadawel | ItemKind::Shara2e7 => {
                sanitize_ooxml_zip(kind, raw)
            }
            _ => Err(invalid()),
        };
    }
    sanitize_engine_json(kind, raw, fresh_doc_id, fresh_crdt_id)
}

/// Whether `kind` has a verified allowlist template sanitizer.
pub const fn is_supported_template_kind(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Nosos
            | ItemKind::Jadawel
            | ItemKind::Wathaeq
            | ItemKind::Rosoom
            | ItemKind::Shara2e7
    )
}

fn sanitize_projection_json(
    kind: ItemKind,
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Result<Vec<u8>, DriveError> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| invalid())?;
    let obj = value.as_object().ok_or_else(invalid)?;
    let schema_ver = obj
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or_else(invalid)?;
    if schema_ver != u64::from(ProjectionDocument::CURRENT_SCHEMA) {
        return Err(invalid());
    }
    let kind_str = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if ItemKind::from_code(kind_str) != Some(kind) {
        return Err(invalid());
    }
    let raw_blocks = obj
        .get("blocks")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;

    let mut clean_blocks = Vec::new();
    for entry in raw_blocks {
        if let Some(block) = allowlist_projection_block(entry) {
            clean_blocks.push(block);
        }
    }

    let doc = ProjectionDocument::new(kind, clean_blocks);
    let mut out = serde_json::to_value(&doc)
        .map_err(|_| invalid())?
        .as_object()
        .cloned()
        .ok_or_else(invalid)?;
    stamp_identities(&mut out, fresh_doc_id, fresh_crdt_id);
    serde_json::to_vec(&Value::Object(out)).map_err(|_| invalid())
}

fn allowlist_projection_block(entry: &Value) -> Option<ExtractableBlock> {
    let obj = entry.as_object()?;
    if obj.get("hidden").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    // Require an EXPLICIT `"visibility": "visible"` marker; blocks without `visibility` are dropped.
    if obj.get("visibility").and_then(Value::as_str) != Some("visible") {
        return None;
    }
    let text = obj.get("text").and_then(Value::as_str)?;
    let locator_val = obj.get("locator")?;
    let locator = serde_json::from_value(locator_val.clone()).ok()?;
    Some(ExtractableBlock {
        locator,
        text: String::from(text),
        visibility: BlockVisibility::Visible,
    })
}

fn sanitize_engine_json(
    kind: ItemKind,
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Result<Vec<u8>, DriveError> {
    let value: Value = serde_json::from_slice(raw).map_err(|_| invalid())?;
    let src = value.as_object().ok_or_else(invalid)?;

    // If `kind` is declared in the payload, it must match the item kind.
    if let Some(k) = src.get("kind").and_then(Value::as_str) {
        if ItemKind::from_code(k) != Some(kind) {
            return Err(invalid());
        }
    }

    let mut out = Map::new();

    // Common allowlisted structural/template-metadata fields (never author/comments/ACLs/etc.).
    copy_if_u64(src, &mut out, "schema_version");
    copy_if_string(src, &mut out, "kind");
    copy_if_string(src, &mut out, "category");
    copy_if_string(src, &mut out, "title_ar");
    copy_if_string(src, &mut out, "title_en");
    copy_if_string(src, &mut out, "description_ar");
    copy_if_string(src, &mut out, "description_en");
    copy_if_string(src, &mut out, "locale");
    copy_if_string(src, &mut out, "direction");

    // Common `blocks` array: explicit `visibility == "visible"` and `!hidden` required.
    if let Some(Value::Array(raw_blocks)) = src.get("blocks") {
        let mut kept = Vec::new();
        for entry in raw_blocks {
            if let Some(clean) = allowlist_generic_block(entry) {
                kept.push(clean);
            }
        }
        out.insert(String::from("blocks"), Value::Array(kept));
    }

    // Engine-specific allowlists modeling each engine's real document structure.
    match kind {
        ItemKind::Nosos => sanitize_nosos_fields(src, &mut out),
        ItemKind::Jadawel => sanitize_jadawel_fields(src, &mut out),
        ItemKind::Wathaeq => sanitize_wathaeq_fields(src, &mut out),
        ItemKind::Rosoom => sanitize_rosoom_fields(src, &mut out),
        ItemKind::Shara2e7 => sanitize_shara2e7_fields(src, &mut out),
        ItemKind::File | ItemKind::Folder => return Err(invalid()),
    }

    stamp_identities(&mut out, fresh_doc_id, fresh_crdt_id);
    serde_json::to_vec(&Value::Object(out)).map_err(|_| invalid())
}

fn stamp_identities(
    out: &mut Map<String, Value>,
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) {
    if let Some(doc_id) = fresh_doc_id {
        out.insert(String::from("doc_id"), Value::String(doc_id.0.to_string()));
    }
    if let Some(crdt_id) = fresh_crdt_id {
        out.insert(String::from("crdt_id"), Value::String(crdt_id.to_string()));
    }
}

fn allowlist_generic_block(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    // Blocks without an explicit `"visibility": "visible"` field are dropped.
    if obj.get("visibility").and_then(Value::as_str) != Some("visible") {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "text");
    clean.insert(
        String::from("visibility"),
        Value::String(String::from("visible")),
    );
    if let Some(loc) = obj.get("locator") {
        if let Ok(parsed) =
            serde_json::from_value::<maktab_protocol::search::SearchLocator>(loc.clone())
        {
            if let Ok(val) = serde_json::to_value(parsed) {
                clean.insert(String::from("locator"), val);
            }
        }
    }
    Some(Value::Object(clean))
}

fn is_hidden(obj: &Map<String, Value>) -> bool {
    if obj.get("hidden").and_then(Value::as_bool) == Some(true)
        || obj.get("vanish").and_then(Value::as_bool) == Some(true)
        || obj.get("web_hidden").and_then(Value::as_bool) == Some(true)
        || obj.get("show").and_then(Value::as_bool) == Some(false)
    {
        return true;
    }
    if let Some(state) = obj.get("state").and_then(Value::as_str) {
        if matches!(state, "hidden" | "veryHidden" | "very_hidden") {
            return true;
        }
    }
    if let Some(vis) = obj.get("visibility").and_then(Value::as_str) {
        if vis != "visible" {
            return true;
        }
    }
    false
}

fn sanitize_nosos_fields(src: &Map<String, Value>, out: &mut Map<String, Value>) {
    if let Some(Value::Array(sections)) = src.get("sections") {
        let kept: Vec<Value> = sections
            .iter()
            .filter_map(allowlist_nosos_section)
            .collect();
        out.insert(String::from("sections"), Value::Array(kept));
    }
    if let Some(Value::Array(paragraphs)) = src.get("paragraphs") {
        let kept: Vec<Value> = paragraphs
            .iter()
            .filter_map(allowlist_nosos_paragraph)
            .collect();
        out.insert(String::from("paragraphs"), Value::Array(kept));
    }
    if let Some(Value::Object(ps)) = src.get("page_setup") {
        out.insert(
            String::from("page_setup"),
            allowlist_scalar_object(
                ps,
                &[
                    "width",
                    "height",
                    "margin_top",
                    "margin_bottom",
                    "margin_left",
                    "margin_right",
                    "orientation",
                    "rtl",
                ],
            ),
        );
    }
    if let Some(Value::Object(styles)) = src.get("styles") {
        out.insert(String::from("styles"), sanitize_style_map(styles));
    }
}

fn allowlist_nosos_section(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "direction");
    if let Some(Value::Array(paragraphs)) = obj.get("paragraphs") {
        let kept: Vec<Value> = paragraphs
            .iter()
            .filter_map(allowlist_nosos_paragraph)
            .collect();
        clean.insert(String::from("paragraphs"), Value::Array(kept));
    }
    if let Some(Value::Array(blocks)) = obj.get("blocks") {
        let kept: Vec<Value> = blocks.iter().filter_map(allowlist_generic_block).collect();
        clean.insert(String::from("blocks"), Value::Array(kept));
    }
    Some(Value::Object(clean))
}

fn allowlist_nosos_paragraph(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "id");
    copy_if_string(obj, &mut clean, "style");
    copy_if_string(obj, &mut clean, "align");
    copy_if_string(obj, &mut clean, "direction");
    copy_if_bool(obj, &mut clean, "rtl");
    copy_if_string(obj, &mut clean, "text");
    if let Some(Value::Array(runs)) = obj.get("runs") {
        let kept: Vec<Value> = runs.iter().filter_map(allowlist_nosos_run).collect();
        clean.insert(String::from("runs"), Value::Array(kept));
    }
    Some(Value::Object(clean))
}

fn allowlist_nosos_run(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    // Drop deleted tracked-change runs; accept inserted text only without change metadata.
    if let Some(change) = obj.get("change").and_then(Value::as_str) {
        if matches!(change, "delete" | "deleted" | "move_from") {
            return None;
        }
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "text");
    copy_if_bool(obj, &mut clean, "bold");
    copy_if_bool(obj, &mut clean, "italic");
    copy_if_bool(obj, &mut clean, "underline");
    copy_if_string(obj, &mut clean, "font");
    copy_if_number(obj, &mut clean, "size");
    copy_if_string(obj, &mut clean, "color");
    copy_if_bool(obj, &mut clean, "rtl");
    copy_if_string(obj, &mut clean, "lang");
    Some(Value::Object(clean))
}

fn sanitize_jadawel_fields(src: &Map<String, Value>, out: &mut Map<String, Value>) {
    if let Some(Value::Array(sheets)) = src.get("sheets") {
        let kept: Vec<Value> = sheets.iter().filter_map(allowlist_jadawel_sheet).collect();
        out.insert(String::from("sheets"), Value::Array(kept));
    }
    if let Some(Value::Object(styles)) = src.get("styles") {
        out.insert(String::from("styles"), sanitize_style_map(styles));
    }
}

fn allowlist_jadawel_sheet(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "id");
    copy_if_string(obj, &mut clean, "name");
    copy_if_string(obj, &mut clean, "direction");
    copy_if_bool(obj, &mut clean, "rtl");
    if let Some(Value::Array(cells)) = obj.get("cells") {
        let kept: Vec<Value> = cells.iter().filter_map(allowlist_jadawel_cell).collect();
        clean.insert(String::from("cells"), Value::Array(kept));
    }
    if let Some(Value::Array(merges)) = obj.get("merged_ranges") {
        let kept: Vec<Value> = merges
            .iter()
            .filter_map(|v| v.as_str().map(|s| Value::String(String::from(s))))
            .collect();
        clean.insert(String::from("merged_ranges"), Value::Array(kept));
    }
    if let Some(Value::Array(cols)) = obj.get("column_specs") {
        let kept: Vec<Value> = cols
            .iter()
            .filter_map(|v| {
                let c = v.as_object()?;
                if is_hidden(c) {
                    return None;
                }
                Some(allowlist_scalar_object(c, &["index", "width"]))
            })
            .collect();
        clean.insert(String::from("column_specs"), Value::Array(kept));
    }
    if let Some(Value::Array(rows)) = obj.get("row_specs") {
        let kept: Vec<Value> = rows
            .iter()
            .filter_map(|v| {
                let r = v.as_object()?;
                if is_hidden(r) {
                    return None;
                }
                Some(allowlist_scalar_object(r, &["index", "height"]))
            })
            .collect();
        clean.insert(String::from("row_specs"), Value::Array(kept));
    }
    if let Some(Value::Object(fp)) = obj.get("freeze_panes") {
        clean.insert(
            String::from("freeze_panes"),
            allowlist_scalar_object(fp, &["row", "col"]),
        );
    }
    Some(Value::Object(clean))
}

fn allowlist_jadawel_cell(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "ref");
    copy_if_string(obj, &mut clean, "cell");
    copy_if_string(obj, &mut clean, "numfmt");
    copy_if_string(obj, &mut clean, "style");
    // Strip external workbook formulas (`[other.xlsx]` or `http://` / `https://`).
    if let Some(formula) = obj.get("formula").and_then(Value::as_str) {
        let lower = formula.to_ascii_lowercase();
        if !lower.contains("http://")
            && !lower.contains("https://")
            && !lower.contains("file://")
            && !formula.contains('[')
        {
            clean.insert(
                String::from("formula"),
                Value::String(String::from(formula)),
            );
        }
    }
    if let Some(val) = obj.get("value") {
        if matches!(
            val,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
        ) {
            clean.insert(String::from("value"), val.clone());
        }
    }
    Some(Value::Object(clean))
}

fn sanitize_wathaeq_fields(src: &Map<String, Value>, out: &mut Map<String, Value>) {
    if let Some(Value::Array(pages)) = src.get("pages") {
        let kept: Vec<Value> = pages
            .iter()
            .filter_map(|v| {
                let obj = v.as_object()?;
                if is_hidden(obj) {
                    return None;
                }
                let mut clean = Map::new();
                copy_if_u64(obj, &mut clean, "page");
                copy_if_u64(obj, &mut clean, "index");
                copy_if_number(obj, &mut clean, "width");
                copy_if_number(obj, &mut clean, "height");
                copy_if_u64(obj, &mut clean, "rotation");
                copy_if_string(obj, &mut clean, "direction");
                if let Some(Value::Array(blocks)) = obj.get("blocks") {
                    let kept_blocks: Vec<Value> =
                        blocks.iter().filter_map(allowlist_generic_block).collect();
                    clean.insert(String::from("blocks"), Value::Array(kept_blocks));
                }
                Some(Value::Object(clean))
            })
            .collect();
        out.insert(String::from("pages"), Value::Array(kept));
    }
    if let Some(Value::Array(outline)) = src.get("outline") {
        let kept: Vec<Value> = outline
            .iter()
            .filter_map(allowlist_wathaeq_outline)
            .collect();
        out.insert(String::from("outline"), Value::Array(kept));
    }
}

fn allowlist_wathaeq_outline(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "title");
    copy_if_u64(obj, &mut clean, "page");
    if let Some(Value::Array(children)) = obj.get("children") {
        let kept: Vec<Value> = children
            .iter()
            .filter_map(allowlist_wathaeq_outline)
            .collect();
        clean.insert(String::from("children"), Value::Array(kept));
    }
    Some(Value::Object(clean))
}

fn sanitize_rosoom_fields(src: &Map<String, Value>, out: &mut Map<String, Value>) {
    if let Some(Value::Array(pages)) = src.get("pages") {
        let kept: Vec<Value> = pages.iter().filter_map(allowlist_rosoom_page).collect();
        out.insert(String::from("pages"), Value::Array(kept));
    }
    if let Some(Value::Array(nodes)) = src.get("nodes") {
        let kept: Vec<Value> = nodes.iter().filter_map(allowlist_rosoom_item).collect();
        out.insert(String::from("nodes"), Value::Array(kept));
    }
    if let Some(Value::Array(edges)) = src.get("edges") {
        let kept: Vec<Value> = edges.iter().filter_map(allowlist_rosoom_item).collect();
        out.insert(String::from("edges"), Value::Array(kept));
    }
    if let Some(Value::Object(styles)) = src.get("styles") {
        out.insert(String::from("styles"), sanitize_style_map(styles));
    }
}

fn allowlist_rosoom_page(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "id");
    copy_if_string(obj, &mut clean, "name");
    copy_if_number(obj, &mut clean, "width");
    copy_if_number(obj, &mut clean, "height");
    copy_if_bool(obj, &mut clean, "grid");
    for key in ["items", "nodes", "shapes", "edges"] {
        if let Some(Value::Array(items)) = obj.get(key) {
            let kept: Vec<Value> = items.iter().filter_map(allowlist_rosoom_item).collect();
            clean.insert(String::from(key), Value::Array(kept));
        }
    }
    Some(Value::Object(clean))
}

fn allowlist_rosoom_item(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    Some(allowlist_scalar_object(
        obj,
        &[
            "id", "kind", "shape", "x", "y", "width", "height", "from", "to", "fill", "stroke",
            "arrow", "align", "anchor", "text", "label", "style",
        ],
    ))
}

fn sanitize_shara2e7_fields(src: &Map<String, Value>, out: &mut Map<String, Value>) {
    copy_if_string(src, out, "aspect_ratio");
    if let Some(Value::Object(theme)) = src.get("theme") {
        out.insert(String::from("theme"), sanitize_style_map(theme));
    }
    if let Some(Value::Array(slides)) = src.get("slides") {
        let kept: Vec<Value> = slides.iter().filter_map(allowlist_shara2e7_slide).collect();
        out.insert(String::from("slides"), Value::Array(kept));
    }
}

fn allowlist_shara2e7_slide(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "id");
    copy_if_u64(obj, &mut clean, "index");
    copy_if_string(obj, &mut clean, "layout");
    copy_if_string(obj, &mut clean, "background");
    copy_if_string(obj, &mut clean, "direction");
    for key in ["shapes", "items"] {
        if let Some(Value::Array(shapes)) = obj.get(key) {
            let kept: Vec<Value> = shapes
                .iter()
                .filter_map(|v| {
                    let s = v.as_object()?;
                    if is_hidden(s) {
                        return None;
                    }
                    Some(allowlist_scalar_object(
                        s,
                        &[
                            "id",
                            "kind",
                            "x",
                            "y",
                            "width",
                            "height",
                            "text",
                            "style",
                            "typography",
                            "fill",
                            "stroke",
                            "align",
                            "rtl",
                        ],
                    ))
                })
                .collect();
            clean.insert(String::from(key), Value::Array(kept));
        }
    }
    if let Some(Value::Array(blocks)) = obj.get("blocks") {
        let kept: Vec<Value> = blocks.iter().filter_map(allowlist_generic_block).collect();
        clean.insert(String::from("blocks"), Value::Array(kept));
    }
    Some(Value::Object(clean))
}

fn sanitize_style_map(styles: &Map<String, Value>) -> Value {
    let mut clean = Map::new();
    for (k, v) in styles {
        match v {
            Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                clean.insert(k.clone(), v.clone());
            }
            Value::Object(inner) => {
                let mut sub = Map::new();
                for (sk, sv) in inner {
                    if matches!(sv, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
                        sub.insert(sk.clone(), sv.clone());
                    }
                }
                clean.insert(k.clone(), Value::Object(sub));
            }
            _ => {}
        }
    }
    Value::Object(clean)
}

fn allowlist_scalar_object(src: &Map<String, Value>, allowed: &[&str]) -> Value {
    let mut clean = Map::new();
    for &key in allowed {
        if let Some(v) = src.get(key) {
            if matches!(v, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
                clean.insert(String::from(key), v.clone());
            }
        }
    }
    Value::Object(clean)
}

fn copy_if_string(src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str) {
    if let Some(Value::String(s)) = src.get(key) {
        dst.insert(String::from(key), Value::String(s.clone()));
    }
}

fn copy_if_bool(src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str) {
    if let Some(Value::Bool(b)) = src.get(key) {
        dst.insert(String::from(key), Value::Bool(*b));
    }
}

fn copy_if_u64(src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str) {
    if let Some(n) = src.get(key).and_then(Value::as_u64) {
        dst.insert(String::from(key), Value::from(n));
    }
}

fn copy_if_number(src: &Map<String, Value>, dst: &mut Map<String, Value>, key: &str) {
    if let Some(Value::Number(n)) = src.get(key) {
        dst.insert(String::from(key), Value::Number(n.clone()));
    }
}

// ---------------------------------------------------------------------------
// Strict OOXML ZIP allowlist sanitizer (Nosos .docx, Jadawel .xlsx, Shara2e7 .pptx)
// ---------------------------------------------------------------------------

struct ZipEntry {
    name: String,
    data: Vec<u8>,
}

fn sanitize_ooxml_zip(kind: ItemKind, raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let entries = parse_zip_strict(raw)?;
    let primary_part = match kind {
        ItemKind::Nosos => "word/document.xml",
        ItemKind::Jadawel => "xl/workbook.xml",
        ItemKind::Shara2e7 => "ppt/presentation.xml",
        _ => return Err(invalid()),
    };

    // For Jadawel, identify hidden/veryHidden sheet targets from xl/workbook.xml + rels first.
    let mut hidden_sheet_targets = BTreeSet::new();
    if kind == ItemKind::Jadawel {
        if let Some(wb) = entries.iter().find(|e| e.name == "xl/workbook.xml") {
            let wb_xml = std::str::from_utf8(&wb.data).map_err(|_| invalid())?;
            let hidden_rids = find_hidden_xlsx_sheet_rids(wb_xml);
            if !hidden_rids.is_empty() {
                if let Some(rels) = entries
                    .iter()
                    .find(|e| e.name == "xl/_rels/workbook.xml.rels")
                {
                    let rels_xml = std::str::from_utf8(&rels.data).map_err(|_| invalid())?;
                    for (rid, target) in parse_rel_targets(rels_xml) {
                        if hidden_rids.contains(&rid) {
                            hidden_sheet_targets.insert(normalize_zip_target("xl/", &target));
                        }
                    }
                }
            }
        }
    }

    // First pass: decide which parts survive the per-engine allowlist and sanitize their content.
    let mut kept_entries: Vec<ZipEntry> = Vec::new();
    let mut kept_names: BTreeSet<String> = BTreeSet::new();

    for entry in &entries {
        if entry.name == "[Content_Types].xml" || entry.name.ends_with(".rels") {
            continue;
        }
        if !is_ooxml_part_allowed(kind, &entry.name) {
            continue;
        }
        if hidden_sheet_targets.contains(&entry.name) {
            continue;
        }
        let cleaned = match kind {
            ItemKind::Nosos if entry.name == "word/document.xml" => {
                let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
                sanitize_docx_document_xml(xml).into_bytes()
            }
            ItemKind::Jadawel if entry.name == "xl/workbook.xml" => {
                let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
                sanitize_xlsx_workbook_xml(xml).into_bytes()
            }
            ItemKind::Jadawel if entry.name.starts_with("xl/worksheets/sheet") => {
                let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
                sanitize_xlsx_sheet_xml(xml).into_bytes()
            }
            ItemKind::Shara2e7 if entry.name.starts_with("ppt/slides/slide") => {
                let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
                if is_pptx_slide_hidden(xml) {
                    continue;
                }
                sanitize_pptx_slide_xml(xml).into_bytes()
            }
            _ => entry.data.clone(),
        };
        kept_names.insert(entry.name.clone());
        kept_entries.push(ZipEntry {
            name: entry.name.clone(),
            data: cleaned,
        });
    }

    if !kept_names.contains(primary_part) {
        return Err(invalid());
    }

    // Second pass: rebuild allowlisted `.rels` files (only internal rels to kept parts; never
    // TargetMode="External", comments, docProps, customXml, signatures or hidden sheets/slides)
    // and `[Content_Types].xml`.
    for entry in &entries {
        if entry.name == "[Content_Types].xml" {
            let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
            let clean = filter_content_types_xml(xml, &kept_names);
            kept_entries.push(ZipEntry {
                name: entry.name.clone(),
                data: clean.into_bytes(),
            });
        } else if is_ooxml_rels_allowed(kind, &entry.name) {
            let xml = std::str::from_utf8(&entry.data).map_err(|_| invalid())?;
            let base_dir = rels_base_dir(&entry.name);
            let clean = filter_rels_xml(xml, base_dir, &kept_names);
            kept_entries.push(ZipEntry {
                name: entry.name.clone(),
                data: clean.into_bytes(),
            });
        }
    }

    kept_entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(write_zip_stored(&kept_entries))
}

fn is_ooxml_part_allowed(kind: ItemKind, name: &str) -> bool {
    if name.contains("..") || name.starts_with('/') || name.contains('\\') {
        return false;
    }
    match kind {
        ItemKind::Nosos => {
            matches!(
                name,
                "word/document.xml"
                    | "word/styles.xml"
                    | "word/numbering.xml"
                    | "word/fontTable.xml"
            ) || is_safe_theme_xml(name, "word/theme/")
                || is_safe_media_asset(name, "word/media/")
        }
        ItemKind::Jadawel => {
            matches!(
                name,
                "xl/workbook.xml" | "xl/styles.xml" | "xl/sharedStrings.xml"
            ) || is_safe_numbered_xml(name, "xl/worksheets/sheet")
                || is_safe_theme_xml(name, "xl/theme/")
        }
        ItemKind::Shara2e7 => {
            name == "ppt/presentation.xml"
                || is_safe_numbered_xml(name, "ppt/slides/slide")
                || is_safe_numbered_xml(name, "ppt/slideLayouts/slideLayout")
                || is_safe_numbered_xml(name, "ppt/slideMasters/slideMaster")
                || is_safe_theme_xml(name, "ppt/theme/")
                || is_safe_media_asset(name, "ppt/media/")
        }
        _ => false,
    }
}

fn is_ooxml_rels_allowed(kind: ItemKind, name: &str) -> bool {
    if name == "_rels/.rels" {
        return true;
    }
    match kind {
        ItemKind::Nosos => name == "word/_rels/document.xml.rels",
        ItemKind::Jadawel => name == "xl/_rels/workbook.xml.rels",
        ItemKind::Shara2e7 => {
            name == "ppt/_rels/presentation.xml.rels"
                || (name.starts_with("ppt/slides/_rels/slide") && name.ends_with(".xml.rels"))
        }
        _ => false,
    }
}

fn is_safe_numbered_xml(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    let Some(num) = rest.strip_suffix(".xml") else {
        return false;
    };
    !num.is_empty() && num.chars().all(|c| c.is_ascii_digit())
}

fn is_safe_theme_xml(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    !rest.contains('/') && rest.ends_with(".xml")
}

fn is_safe_media_asset(name: &str, prefix: &str) -> bool {
    let Some(rest) = name.strip_prefix(prefix) else {
        return false;
    };
    if rest.contains('/') {
        return false;
    }
    let lower = rest.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
}

fn rels_base_dir(rels_path: &str) -> &str {
    if rels_path == "_rels/.rels" {
        ""
    } else if let Some((dir, _)) = rels_path.split_once("_rels/") {
        dir
    } else {
        ""
    }
}

fn normalize_zip_target(base_dir: &str, target: &str) -> String {
    if let Some(stripped) = target.strip_prefix('/') {
        return String::from(stripped);
    }
    let combined = format!("{base_dir}{target}");
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn sanitize_docx_document_xml(xml: &str) -> String {
    let mut s = String::from(xml);
    // Strip comments, deleted/moved-from tracked changes, property revision history.
    for tag in [
        "w:del",
        "w:moveFrom",
        "w:rPrChange",
        "w:pPrChange",
        "w:tblPrChange",
        "w:sectPrChange",
        "w:trPrChange",
        "w:tcPrChange",
        "w:commentRangeStart",
        "w:commentRangeEnd",
        "w:commentReference",
    ] {
        s = strip_xml_element(&s, tag);
    }
    // Unwrap accepted insertions / moveTo wrappers (removing author/date metadata on the tag)
    // and strip hyperlink wrappers so external URLs/relationships cannot survive.
    for tag in ["w:ins", "w:moveTo", "w:hyperlink"] {
        s = unwrap_xml_element(&s, tag);
    }
    // Drop runs (`<w:r>...</w:r>`) containing hidden/vanished text markers.
    s = strip_runs_matching(&s, &["<w:vanish", "<w:webHidden"]);
    s
}

fn sanitize_xlsx_workbook_xml(xml: &str) -> String {
    let mut s = strip_xml_element(xml, "externalReferences");
    s = strip_xml_element(&s, "extLst");
    // Drop `<sheet ... state="hidden" .../>` and `state="veryHidden"`.
    strip_self_closing_tags_matching(&s, "sheet", &["state=\"hidden\"", "state=\"veryHidden\""])
}

fn sanitize_xlsx_sheet_xml(xml: &str) -> String {
    let mut s = String::from(xml);
    for tag in ["hyperlinks", "legacyDrawing", "extLst", "ignoredErrors"] {
        s = strip_xml_element(&s, tag);
    }
    s = strip_elements_with_attr(&s, "row", "hidden=\"1\"");
    s = strip_self_closing_tags_matching(&s, "col", &["hidden=\"1\""]);
    s
}

fn is_pptx_slide_hidden(xml: &str) -> bool {
    if let Some(pos) = xml.find("<p:sld") {
        if let Some(end) = xml[pos..].find('>') {
            let tag = &xml[pos..pos + end];
            if tag.contains("show=\"0\"") || tag.contains("show='0'") {
                return true;
            }
        }
    }
    false
}

fn sanitize_pptx_slide_xml(xml: &str) -> String {
    let mut s = String::from(xml);
    for tag in ["p:extLst", "a:hlinkClick", "a:hlinkMouseOver"] {
        s = strip_xml_element(&s, tag);
    }
    s
}

fn find_hidden_xlsx_sheet_rids(xml: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<sheet ") {
        let after = &rest[pos..];
        let Some(end) = after.find('>') else { break };
        let tag = &after[..=end];
        if tag.contains("state=\"hidden\"") || tag.contains("state=\"veryHidden\"") {
            if let Some(rid) = extract_xml_attr(tag, "r:id") {
                out.insert(rid);
            }
        }
        rest = &after[end + 1..];
    }
    out
}

fn parse_rel_targets(rels_xml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = rels_xml;
    while let Some(pos) = rest.find("<Relationship ") {
        let after = &rest[pos..];
        let Some(end) = after.find('>') else { break };
        let tag = &after[..=end];
        if let (Some(id), Some(target)) =
            (extract_xml_attr(tag, "Id"), extract_xml_attr(tag, "Target"))
        {
            out.push((id, target));
        }
        rest = &after[end + 1..];
    }
    out
}

fn filter_rels_xml(xml: &str, base_dir: &str, kept_names: &BTreeSet<String>) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find("<Relationship ") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=end];
        let is_external =
            tag.contains("TargetMode=\"External\"") || tag.contains("TargetMode='External'");
        let target_ok = !is_external
            && extract_xml_attr(tag, "Target").is_some_and(|t| {
                let norm = normalize_zip_target(base_dir, &t);
                kept_names.contains(&norm)
            });
        if target_ok {
            out.push_str(tag);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn filter_content_types_xml(xml: &str, kept_names: &BTreeSet<String>) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find("<Override ") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=end];
        let keep = extract_xml_attr(tag, "PartName").is_some_and(|pn| {
            let trimmed = pn.strip_prefix('/').unwrap_or(&pn);
            kept_names.contains(trimmed)
        });
        if keep {
            out.push_str(tag);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn extract_xml_attr(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    Some(String::from(&tag[start..start + end]))
}

fn strip_xml_element(xml: &str, tag: &str) -> String {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find(&open_prefix) {
        let after = &rest[pos..];
        let next_ch = after[open_prefix.len()..].chars().next();
        if !matches!(next_ch, Some(' ' | '>' | '/' | '\t' | '\n' | '\r')) {
            out.push_str(&rest[..pos + open_prefix.len()]);
            rest = &after[open_prefix.len()..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let Some(gt) = after.find('>') else {
            return out;
        };
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
        } else if let Some(close_pos) = after[gt + 1..].find(&close_tag) {
            rest = &after[gt + 1 + close_pos + close_tag.len()..];
        } else {
            rest = &after[gt + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn unwrap_xml_element(xml: &str, tag: &str) -> String {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find(&open_prefix) {
        let after = &rest[pos..];
        let next_ch = after[open_prefix.len()..].chars().next();
        if !matches!(next_ch, Some(' ' | '>' | '/' | '\t' | '\n' | '\r')) {
            out.push_str(&rest[..pos + open_prefix.len()]);
            rest = &after[open_prefix.len()..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let Some(gt) = after.find('>') else {
            return out;
        };
        rest = &after[gt + 1..];
    }
    out.push_str(rest);
    out.replace(&close_tag, "")
}

fn strip_runs_matching(xml: &str, markers: &[&str]) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find("<w:r") {
        let after = &rest[pos..];
        let next_ch = after[4..].chars().next();
        if !matches!(next_ch, Some(' ' | '>')) {
            out.push_str(&rest[..pos + 4]);
            rest = &after[4..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let Some(close_pos) = after.find("</w:r>") else {
            out.push_str(after);
            return out;
        };
        let run_block = &after[..close_pos + 6];
        if !markers.iter().any(|m| run_block.contains(m)) {
            out.push_str(run_block);
        }
        rest = &after[close_pos + 6..];
    }
    out.push_str(rest);
    out
}

fn strip_self_closing_tags_matching(xml: &str, tag: &str, needles: &[&str]) -> String {
    let open = format!("<{tag} ");
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find(&open) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let elem = &after[..=end];
        if !needles.iter().any(|n| elem.contains(n)) {
            out.push_str(elem);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn strip_elements_with_attr(xml: &str, tag: &str, needle: &str) -> String {
    let open = format!("<{tag} ");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find(&open) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(gt) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let open_tag = &after[..=gt];
        if open_tag.contains(needle) {
            if after[..gt].ends_with('/') {
                rest = &after[gt + 1..];
            } else if let Some(cpos) = after[gt + 1..].find(&close) {
                rest = &after[gt + 1 + cpos + close.len()..];
            } else {
                rest = &after[gt + 1..];
            }
        } else {
            out.push_str(open_tag);
            rest = &after[gt + 1..];
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Minimal strict ZIP reader (stored + deflate via miniz_oxide) & writer
// ---------------------------------------------------------------------------

fn read_u16_le(bytes: &[u8], off: usize) -> Result<u16, DriveError> {
    let slice = bytes.get(off..off + 2).ok_or_else(invalid)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32, DriveError> {
    let slice = bytes.get(off..off + 4).ok_or_else(invalid)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn parse_zip_strict(raw: &[u8]) -> Result<Vec<ZipEntry>, DriveError> {
    if raw.len() < 22 {
        return Err(invalid());
    }
    // Locate EOCD scanning backwards within max ZIP comment window (65535 + 22).
    let search_start = raw.len().saturating_sub(65_557);
    let eocd_off = (search_start..=raw.len() - 22)
        .rev()
        .find(|&i| &raw[i..i + 4] == ZIP_EOCD_SIG)
        .ok_or_else(invalid)?;

    let total_entries = usize::from(read_u16_le(raw, eocd_off + 10)?);
    if total_entries == 0 || total_entries > MAX_ZIP_ENTRIES {
        return Err(invalid());
    }
    let cd_size = usize::try_from(read_u32_le(raw, eocd_off + 12)?).map_err(|_| invalid())?;
    let cd_offset = usize::try_from(read_u32_le(raw, eocd_off + 16)?).map_err(|_| invalid())?;
    let cd_end = cd_offset.checked_add(cd_size).ok_or_else(invalid)?;
    if cd_end > eocd_off {
        return Err(invalid());
    }

    let mut pos = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);
    let mut total_uncompressed = 0usize;

    for _ in 0..total_entries {
        if raw.get(pos..pos + 4) != Some(ZIP_CENTRAL_SIG) {
            return Err(invalid());
        }
        let method = read_u16_le(raw, pos + 10)?;
        let expected_crc = read_u32_le(raw, pos + 16)?;
        let comp_size = usize::try_from(read_u32_le(raw, pos + 20)?).map_err(|_| invalid())?;
        let uncomp_size = usize::try_from(read_u32_le(raw, pos + 24)?).map_err(|_| invalid())?;
        let name_len = usize::from(read_u16_le(raw, pos + 28)?);
        let extra_len = usize::from(read_u16_le(raw, pos + 30)?);
        let comment_len = usize::from(read_u16_le(raw, pos + 32)?);
        let local_off = usize::try_from(read_u32_le(raw, pos + 42)?).map_err(|_| invalid())?;

        if uncomp_size > MAX_ZIP_ENTRY_BYTES {
            return Err(invalid());
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncomp_size)
            .ok_or_else(invalid)?;
        if total_uncompressed > MAX_ZIP_TOTAL_BYTES {
            return Err(invalid());
        }

        let name_bytes = raw.get(pos + 46..pos + 46 + name_len).ok_or_else(invalid)?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| invalid())?
            .to_owned();
        pos = pos
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(invalid)?;

        // Verify local file header.
        if raw.get(local_off..local_off + 4) != Some(ZIP_LOCAL_SIG) {
            return Err(invalid());
        }
        let l_name_len = usize::from(read_u16_le(raw, local_off + 26)?);
        let l_extra_len = usize::from(read_u16_le(raw, local_off + 28)?);
        let data_off = local_off
            .checked_add(30 + l_name_len + l_extra_len)
            .ok_or_else(invalid)?;
        let comp_bytes = raw
            .get(data_off..data_off + comp_size)
            .ok_or_else(invalid)?;

        let data = match method {
            0 => comp_bytes.to_vec(),
            8 => {
                miniz_oxide::inflate::decompress_to_vec_with_limit(comp_bytes, MAX_ZIP_ENTRY_BYTES)
                    .map_err(|_| invalid())?
            }
            _ => return Err(invalid()),
        };
        if data.len() != uncomp_size || crc32_ieee(&data) != expected_crc {
            return Err(invalid());
        }
        entries.push(ZipEntry { name, data });
    }

    Ok(entries)
}

fn write_zip_stored(entries: &[ZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let local_off = out.len() as u32;
        let name_bytes = entry.name.as_bytes();
        let crc = crc32_ieee(&entry.data);
        let size = entry.data.len() as u32;

        // Local file header (method = 0 stored, zeroed timestamps/metadata).
        out.extend_from_slice(ZIP_LOCAL_SIG);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&entry.data);

        // Central directory header.
        central.extend_from_slice(ZIP_CENTRAL_SIG);
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    out.extend_from_slice(ZIP_EOCD_SIG);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
