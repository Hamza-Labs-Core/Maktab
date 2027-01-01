//! Allowlist-based, fail-closed template cleaner (S06-03).
//!
//! What "Inspect Document" does in Word, for the five Maktab file kinds: a template is
//! published without comments, revisions, people, links, hidden content, custom data,
//! signatures, ACLs or history.
//!
//! * Every output is rebuilt from what is on a list, never by deleting what is on one.
//! * Word, Excel and PowerPoint packages go through [`ooxml`], which reads every part with
//!   an XML parser and writes it again; pictures go through [`image`].
//! * Diagrams go through [`diagram`].
//! * Maktab JSON models and [`ProjectionDocument`] are rebuilt below.
//! * Anything else fails closed with `InvalidInput` and a [`TemplateRefusal`] that tells the
//!   person why: plain files, folders, PDF, damaged packages, charts, text boxes, and any
//!   markup the cleaner does not know.

mod color;
mod diagram;
mod image;
mod ooxml;
mod sheet;
mod slide;
mod vocab;
mod word;
pub(super) mod xml;
mod zip;

use crate::drive::indexer::{BlockVisibility, ExtractableBlock, ProjectionDocument};
use crate::drive::DriveError;
use maktab_protocol::drive::{BlobPurpose, ItemId, ItemKind, TemplateRefusal};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const ZIP_LOCAL_SIG: &[u8; 4] = b"PK\x03\x04";

/// A file that cannot be read as what it says it is.
fn invalid() -> DriveError {
    refuse(TemplateRefusal::Damaged)
}

/// A file refused for `reason`, which the person is told in both languages.
fn refuse(reason: TemplateRefusal) -> DriveError {
    DriveError::refused(reason)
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
        return Err(refuse(TemplateRefusal::NotSupported));
    }
    if purpose == BlobPurpose::Projection {
        return sanitize_projection_json(kind, raw, fresh_doc_id, fresh_crdt_id);
    }
    sanitize_template_bytes(kind, raw, fresh_doc_id, fresh_crdt_id)
}

/// Allowlist-sanitize a template payload for `kind` (`Nosos`, `Jadawel`, `Wathaeq`, `Rosoom`,
/// or `Shara2e7`).
///
/// Refuses anything but a JSON model unless it is a valid package for `Nosos` (`.docx`),
/// `Jadawel` (`.xlsx`) or `Shara2e7` (`.pptx`), or a diagram for `Rosoom`.
pub fn sanitize_template_bytes(
    kind: ItemKind,
    raw: &[u8],
    fresh_doc_id: Option<ItemId>,
    fresh_crdt_id: Option<Uuid>,
) -> Result<Vec<u8>, DriveError> {
    if !is_supported_template_kind(kind) {
        return Err(refuse(TemplateRefusal::NotSupported));
    }
    if raw.is_empty() {
        return Err(invalid());
    }
    if raw.starts_with(ZIP_LOCAL_SIG) {
        return match kind {
            ItemKind::Nosos | ItemKind::Jadawel | ItemKind::Shara2e7 => ooxml::clean(kind, raw),
            _ => Err(refuse(TemplateRefusal::NotSupported)),
        };
    }
    if kind == ItemKind::Rosoom && raw.trim_ascii_start().starts_with(b"<") {
        return diagram::clean(raw);
    }
    if !raw.trim_ascii_start().starts_with(b"{") {
        // A PDF, a picture, or a package given as the wrong kind.
        return Err(refuse(TemplateRefusal::NotSupported));
    }
    sanitize_engine_json(kind, raw, fresh_doc_id, fresh_crdt_id)
}

/// Put the parts of a generated file into one package.
pub(super) fn package(parts: &[(&str, String)]) -> Vec<u8> {
    let entries: Vec<zip::ZipEntry> = parts
        .iter()
        .map(|(name, text)| zip::ZipEntry {
            name: (*name).to_owned(),
            data: text.clone().into_bytes(),
        })
        .collect();
    zip::write_zip_stored(&entries)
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
    if is_hidden(obj) {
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

/// Whether a JSON flag is set. A value that says neither counts as `unsure`, so a spelling
/// nobody thought of hides content instead of showing it.
fn is_set(value: &Value, unsure: bool) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" => true,
            "" | "0" | "false" | "off" | "no" => false,
            _ => unsure,
        },
        Value::Array(_) | Value::Object(_) => unsure,
    }
}

/// Switched off, or removed by a tracked change.
fn is_hidden(obj: &Map<String, Value>) -> bool {
    let given = |key: &str| obj.get(key).filter(|v| !v.is_null());
    ["hidden", "vanish", "web_hidden", "deleted"]
        .iter()
        .any(|key| given(key).is_some_and(|v| is_set(v, true)))
        || given("show").is_some_and(|v| !is_set(v, false))
        || ["state", "visibility"]
            .iter()
            .any(|key| given(key).is_some_and(|v| v.as_str() != Some("visible")))
        || given("change").is_some_and(|change| {
            !matches!(
                change.as_str(),
                Some("insert" | "inserted" | "move_to" | "format" | "none" | "")
            )
        })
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
        let styles = sanitize_style_map(styles, out);
        out.insert(String::from("styles"), styles);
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
    match obj.get("runs") {
        // The paragraph text repeats its runs, the removed ones too: say it again from
        // the runs that stay.
        Some(Value::Array(runs)) => {
            let kept: Vec<Value> = runs.iter().filter_map(allowlist_nosos_run).collect();
            if obj.contains_key("text") {
                let text: String = kept
                    .iter()
                    .filter_map(|run| run.get("text").and_then(Value::as_str))
                    .collect();
                clean.insert(String::from("text"), Value::String(text));
            }
            clean.insert(String::from("runs"), Value::Array(kept));
        }
        Some(_) => return None,
        None => copy_if_string(obj, &mut clean, "text"),
    }
    Some(Value::Object(clean))
}

fn allowlist_nosos_run(entry: &Value) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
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
        let removed: Vec<String> = sheets
            .iter()
            .filter_map(Value::as_object)
            .filter(|sheet| is_hidden(sheet))
            .flat_map(|sheet| [sheet.get("name"), sheet.get("id")])
            .filter_map(|name| name.and_then(Value::as_str))
            .filter(|name| !name.is_empty())
            .map(str::to_lowercase)
            .collect();
        let kept: Vec<Value> = sheets
            .iter()
            .filter_map(|sheet| allowlist_jadawel_sheet(sheet, &removed))
            .collect();
        out.insert(String::from("sheets"), Value::Array(kept));
    }
    if let Some(Value::Object(styles)) = src.get("styles") {
        let styles = sanitize_style_map(styles, out);
        out.insert(String::from("styles"), styles);
    }
}

/// The rows or columns (from 0) that `specs` hides, by flag or by a size of zero.
/// `None` when a hidden one does not say which it is.
fn hidden_lines(specs: Option<&Value>, size: &str) -> Option<BTreeSet<u64>> {
    let mut out = BTreeSet::new();
    for spec in specs.and_then(Value::as_array).into_iter().flatten() {
        let spec = spec.as_object()?;
        if line_is_hidden(spec, size) {
            out.insert(spec.get("index").and_then(Value::as_u64)?);
        }
    }
    Some(out)
}

fn line_is_hidden(spec: &Map<String, Value>, size: &str) -> bool {
    is_hidden(spec)
        || spec
            .get(size)
            .and_then(Value::as_f64)
            .is_some_and(|s| s <= 0.0)
}

/// Whether a cell sits in a hidden row or column, or may do.
fn cell_is_covered(cell: &Value, columns: &BTreeSet<u64>, rows: &BTreeSet<u64>) -> bool {
    if columns.is_empty() && rows.is_empty() {
        return false;
    }
    // Every position the cell gives must be a visible one.
    let mut known = false;
    for reference in ["ref", "cell"].iter().filter_map(|key| cell.get(*key)) {
        let Some((column, row)) = reference.as_str().and_then(ooxml::cell_position) else {
            return true;
        };
        known = true;
        if columns.contains(&(column as u64 - 1)) || rows.contains(&(row as u64 - 1)) {
            return true;
        }
    }
    !known
}

fn allowlist_jadawel_sheet(entry: &Value, removed: &[String]) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let columns = hidden_lines(obj.get("column_specs"), "width")?;
    let rows = hidden_lines(obj.get("row_specs"), "height")?;
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "id");
    copy_if_string(obj, &mut clean, "name");
    copy_if_string(obj, &mut clean, "direction");
    copy_if_bool(obj, &mut clean, "rtl");
    if let Some(Value::Array(cells)) = obj.get("cells") {
        let kept: Vec<Value> = cells
            .iter()
            .filter(|cell| !cell_is_covered(cell, &columns, &rows))
            .filter_map(|cell| allowlist_jadawel_cell(cell, removed))
            .collect();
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
                if line_is_hidden(c, "width") {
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
                if line_is_hidden(r, "height") {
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

fn allowlist_jadawel_cell(entry: &Value, removed: &[String]) -> Option<Value> {
    let obj = entry.as_object()?;
    if is_hidden(obj) {
        return None;
    }
    let mut clean = Map::new();
    copy_if_string(obj, &mut clean, "ref");
    copy_if_string(obj, &mut clean, "cell");
    copy_if_string(obj, &mut clean, "numfmt");
    copy_if_string(obj, &mut clean, "style");
    // A formula that reaches another workbook, a link or a removed sheet keeps its value only.
    if let Some(formula) = obj.get("formula").and_then(Value::as_str) {
        if !ooxml::formula_is_unsafe(removed, formula) {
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
        let styles = sanitize_style_map(styles, out);
        out.insert(String::from("styles"), styles);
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
        out.insert(
            String::from("theme"),
            allowlist_scalar_object(theme, THEME_KEYS),
        );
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

/// What a style may set.
const STYLE_KEYS: &[&str] = &[
    "font",
    "font_family",
    "font_latin",
    "font_arabic",
    "size",
    "font_size",
    "weight",
    "bold",
    "italic",
    "underline",
    "strike",
    "color",
    "background",
    "fill",
    "stroke",
    "stroke_width",
    "border",
    "align",
    "valign",
    "direction",
    "rtl",
    "indent",
    "line_height",
    "spacing",
    "space_before",
    "space_after",
    "numfmt",
    "wrap",
    "rounded",
    "opacity",
];

const THEME_KEYS: &[&str] = &[
    "primary",
    "secondary",
    "accent",
    "accent1",
    "accent2",
    "accent3",
    "accent4",
    "accent5",
    "accent6",
    "dark1",
    "dark2",
    "light1",
    "light2",
    "background",
    "foreground",
    "text",
    "link",
    "font",
    "font_latin",
    "font_arabic",
    "heading_font",
    "body_font",
];

/// Names a style may have without being used in the document.
const STYLE_NAMES: &[&str] = &[
    "normal", "default", "body", "title", "subtitle", "heading", "heading1", "heading2",
    "heading3", "heading4", "heading5", "heading6", "h1", "h2", "h3", "h4", "h5", "h6", "caption",
    "quote", "code", "list", "table", "cell", "total", "currency", "percent", "date", "node",
    "edge", "shape",
];

/// Rebuild a style table: settings at its top level, and named styles made of settings. A
/// name that is neither common nor used by the content that stays is left out.
fn sanitize_style_map(styles: &Map<String, Value>, content: &Map<String, Value>) -> Value {
    let mut used = BTreeSet::new();
    for value in content.values() {
        collect_styles(value, &mut used);
    }
    let Value::Object(mut clean) = allowlist_scalar_object(styles, STYLE_KEYS) else {
        return Value::Object(Map::new());
    };
    for (name, style) in styles {
        if let Value::Object(style) = style {
            if STYLE_NAMES.contains(&name.as_str()) || used.contains(name.as_str()) {
                clean.insert(name.clone(), allowlist_scalar_object(style, STYLE_KEYS));
            }
        }
    }
    Value::Object(clean)
}

fn collect_styles<'a>(value: &'a Value, out: &mut BTreeSet<&'a str>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match value {
                    Value::String(name) if key == "style" => {
                        out.insert(name);
                    }
                    other => collect_styles(other, out),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|value| collect_styles(value, out)),
        _ => {}
    }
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
