//! What can still be shown of a diagram too large to open whole (`S01-06`).
//!
//! A `.drawio` file past the editor's limits, or past the viewer's limits for the whole
//! file at once, is split into its pages. Each page is read on its own, and a page that
//! is still too large keeps as many of its shapes as can be read, with the connectors
//! between them. Pages that cannot be read at all stay in the list, empty, so the page
//! tabs still match the file. Nothing here ever writes the file.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use flate2::read::DeflateDecoder;
use rosoom_core::{Document, Item, Page};
use std::collections::HashSet;
use std::io::Read;

/// Most pages a diagram can have, as in the editor.
const MAX_PAGES: usize = 64;
/// Most shapes and connectors tried on one page before cutting it down further.
const MAX_PAGE_CELLS: usize = 4_000;
/// Most text one compressed page may expand to.
const MAX_PAGE_XML: usize = 2 * 1024 * 1024;
/// Most XML nodes read from the whole file while splitting it.
const MAX_FILE_NODES: usize = 1_000_000;
/// Drawn items kept across all pages, so a huge file cannot exhaust the worker.
const MAX_SHOWN_ITEMS: usize = 400_000;

/// The pages that could be read, and whether anything had to be left out.
pub fn show_what_fits(bytes: &[u8]) -> Option<(Document, bool)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_FILE_NODES as u32,
        ..Default::default()
    };
    let file = roxmltree::Document::parse_with_options(text, options).ok()?;
    let root = file.root_element();
    let mut doc = Document::default();
    let mut left_out = false;
    let mut shown = 0usize;
    let mut any = false;
    let mut push_page = |name: &str, model: Option<&str>| {
        let read = model
            .filter(|_| shown < MAX_SHOWN_ITEMS)
            .and_then(|model| read_page(name, model));
        match read {
            Some((page, cut)) => {
                shown += count_items(&page.items);
                left_out |= cut;
                any |= !page.items.is_empty();
                doc.pages.push(page);
            }
            None => {
                left_out = true;
                let (w, h) = model.map_or((850.0, 1100.0), page_size);
                doc.pages.push(Page::new(name, w, h));
            }
        }
    };
    match root.tag_name().name() {
        "mxGraphModel" => push_page("Page-1", Some(&text[root.range()])),
        "mxfile" => {
            for (index, diagram) in root
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "diagram")
                .enumerate()
            {
                if index >= MAX_PAGES {
                    left_out = true;
                    break;
                }
                let name = diagram.attribute("name").unwrap_or("Diagram");
                // Expand and parse one page at a time so at most one decompressed XML
                // buffer lives in worker memory.
                let expanded: Option<String>;
                let model = match diagram.first_element_child() {
                    Some(model) => Some(&text[model.range()]),
                    None => {
                        expanded = diagram.text().and_then(expand_page);
                        expanded.as_deref()
                    }
                };
                push_page(name, model);
            }
        }
        _ => return None,
    }
    any.then_some((doc, left_out))
}

/// Text of a compressed page: base64, raw deflate, then percent-encoded XML.
fn expand_page(text: &str) -> Option<String> {
    let text = text.trim();
    if text.starts_with('<') {
        return Some(text.to_owned());
    }
    let packed: String = text.split_whitespace().collect();
    let raw = STANDARD.decode(packed).ok()?;
    let mut out = Vec::new();
    DeflateDecoder::new(raw.as_slice())
        .take(MAX_PAGE_XML as u64 + 1)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() > MAX_PAGE_XML {
        return None;
    }
    percent_encoding::percent_decode(&out)
        .decode_utf8()
        .ok()
        .map(|s| s.into_owned())
}

fn page_size(model: &str) -> (f32, f32) {
    let read = |name: &str, fallback: f32| {
        let start = model.find(&format!("{name}=\""))? + name.len() + 2;
        let end = model[start..].find('"')? + start;
        model[start..end]
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .or(Some(fallback))
    };
    (
        read("pageWidth", 850.0).unwrap_or(850.0),
        read("pageHeight", 1100.0).unwrap_or(1100.0),
    )
}

/// One page, whole if it can be read, else cut down. True when something was left out.
fn read_page(name: &str, model: &str) -> Option<(Page, bool)> {
    if let Some(read) = parse_one(name, model) {
        return Some(read);
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_FILE_NODES as u32,
        ..Default::default()
    };
    let tree = roxmltree::Document::parse_with_options(model, options).ok()?;
    let graph = tree.root_element();
    let cells_root = graph
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "root")?;
    let head = &model[graph.range().start..cells_root.range().start];
    let units: Vec<Unit<'_>> = cells_root
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|n| Unit::of(n, model))
        .collect();
    let mut keep = units.len().min(MAX_PAGE_CELLS);
    while keep > 0 {
        let kept = pick(&units, keep);
        let mut cut = String::with_capacity(head.len() + 64);
        cut.push_str(head);
        cut.push_str("<root>");
        for unit in &kept {
            cut.push_str(unit.xml);
        }
        cut.push_str("</root></mxGraphModel>");
        if let Some((page, _)) = parse_one(name, &cut) {
            return Some((page, true));
        }
        keep /= 2;
    }
    None
}

/// Read one page through the viewer, as a file of its own. True when the viewer says
/// that it left something out.
fn parse_one(name: &str, model: &str) -> Option<(Page, bool)> {
    let mut file = String::with_capacity(model.len() + name.len() + 48);
    file.push_str("<mxfile><diagram name=\"");
    for c in name.chars() {
        match c {
            '&' => file.push_str("&amp;"),
            '<' => file.push_str("&lt;"),
            '>' => file.push_str("&gt;"),
            '"' => file.push_str("&quot;"),
            c => file.push(c),
        }
    }
    file.push_str("\">");
    file.push_str(model);
    file.push_str("</diagram></mxfile>");
    let read = rosoom_core::parse(file.as_bytes()).ok()?;
    let cut = !read.unshown.is_empty();
    Some((read.pages.into_iter().next()?, cut))
}

/// One cell of a page, with what it connects when it is a connector.
struct Unit<'a> {
    xml: &'a str,
    id: Option<&'a str>,
    edge: Option<(Option<&'a str>, Option<&'a str>)>,
}

impl<'a> Unit<'a> {
    fn of(node: roxmltree::Node<'a, 'a>, text: &'a str) -> Self {
        let cell = node
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "mxCell")
            .unwrap_or(node);
        let edge = (cell.attribute("edge") == Some("1"))
            .then(|| (cell.attribute("source"), cell.attribute("target")));
        Self {
            xml: &text[node.range()],
            id: node.attribute("id").or_else(|| cell.attribute("id")),
            edge,
        }
    }
}

/// The first `keep` cells, shapes before connectors, keeping only connectors whose
/// ends are both still there. Document order is kept.
fn pick<'u, 'a>(units: &'u [Unit<'a>], keep: usize) -> Vec<&'u Unit<'a>> {
    let mut ids: HashSet<&str> = HashSet::new();
    let mut chosen = vec![false; units.len()];
    let mut left = keep;
    for (i, unit) in units.iter().enumerate() {
        if left == 0 {
            break;
        }
        if unit.edge.is_none() {
            chosen[i] = true;
            left -= 1;
            if let Some(id) = unit.id {
                ids.insert(id);
            }
        }
    }
    let present = |end: Option<&str>| end.is_none_or(|id| ids.contains(id));
    for (i, unit) in units.iter().enumerate() {
        if left == 0 {
            break;
        }
        if let Some((from, to)) = unit.edge {
            if present(from) && present(to) {
                chosen[i] = true;
                left -= 1;
            }
        }
    }
    units
        .iter()
        .zip(chosen)
        .filter_map(|(unit, on)| on.then_some(unit))
        .collect()
}

fn count_items(items: &[Item]) -> usize {
    items
        .iter()
        .map(|item| match item {
            Item::Group { items, .. } | Item::Shadow(items) => 1 + count_items(items),
            _ => 1,
        })
        .sum()
}
