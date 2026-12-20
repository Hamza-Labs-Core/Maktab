//! XML in and out of the template cleaner.
//!
//! Input is read by a real parser with namespaces. A document type declaration, an
//! undeclared prefix, a document nested too deeply or one with too many nodes is refused.
//! Output is written from an owned tree, so nothing of the source text survives on its
//! own: no comments, processing instructions, unused namespaces or original quoting.

use super::invalid;
use crate::drive::DriveError;
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::BTreeSet;

pub(super) const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(super) const NS_X: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub(super) const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
pub(super) const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(super) const NS_PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
pub(super) const NS_WP: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
pub(super) const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(super) const NS_MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
pub(super) const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(super) const NS_CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
pub(super) const NS_XML: &str = "http://www.w3.org/XML/1998/namespace";
/// Every Office extension vocabulary lives under this root.
pub(super) const NS_MS_OFFICE: &str = "http://schemas.microsoft.com/office/";

const MAX_NODES: u32 = 2_000_000;
/// Deeper nesting than any real document; it also bounds the cleaner's own recursion.
const MAX_DEPTH: usize = 128;

/// Parse a UTF-8 XML part.
pub(super) fn parse(bytes: &[u8]) -> Result<Document<'_>, DriveError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, options).map_err(|_| invalid())?;
    let mut depth = 0usize;
    let mut cursor = doc.root().first_child();
    while let Some(node) = cursor {
        if depth > MAX_DEPTH {
            return Err(invalid());
        }
        if let Some(child) = node.first_child() {
            depth += 1;
            cursor = Some(child);
            continue;
        }
        let mut at = node;
        cursor = loop {
            if let Some(next) = at.next_sibling() {
                break Some(next);
            }
            match at.parent() {
                Some(parent) if !parent.is_root() => {
                    depth -= 1;
                    at = parent;
                }
                _ => break None,
            }
        };
    }
    Ok(doc)
}

pub(super) fn ns<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().namespace().unwrap_or("")
}

pub(super) fn is(node: Node<'_, '_>, namespace: &str, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && ns(node) == namespace
}

pub(super) fn child<'a, 'i>(
    node: Node<'a, 'i>,
    namespace: &str,
    name: &str,
) -> Option<Node<'a, 'i>> {
    node.children().find(|c| is(*c, namespace, name))
}

/// `1`, `true` and `on` are set; `0`, `false` and `off` are not. Anything else is refused,
/// because guessing wrong would show hidden content.
pub(super) fn on_off(value: &str) -> Result<bool, DriveError> {
    match value.trim() {
        "1" | "true" | "on" => Ok(true),
        "0" | "false" | "off" => Ok(false),
        _ => Err(invalid()),
    }
}

/// An optional on/off attribute without a namespace.
pub(super) fn flag(node: Node<'_, '_>, name: &str) -> Result<Option<bool>, DriveError> {
    node.attribute(name).map(on_off).transpose()
}

/// An element of the rebuilt part.
#[derive(Clone, Debug)]
pub(super) struct El {
    pub ns: &'static str,
    pub name: String,
    /// Namespace (empty for none), local name, value.
    pub attrs: Vec<(&'static str, String, String)>,
    pub children: Vec<Item>,
}

#[derive(Clone, Debug)]
pub(super) enum Item {
    El(El),
    Text(String),
}

impl El {
    pub fn new(ns: &'static str, name: &str) -> Self {
        Self {
            ns,
            name: name.to_owned(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn attr(mut self, name: &str, value: impl Into<String>) -> Self {
        self.attrs.push(("", name.to_owned(), value.into()));
        self
    }

    pub fn push(&mut self, child: El) {
        self.children.push(Item::El(child));
    }

    /// The element as a complete part.
    pub fn to_part(&self) -> Vec<u8> {
        let mut used = BTreeSet::new();
        collect_ns(self, &mut used);
        let mut out =
            String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
        write_el(self, Some(&used), &mut out);
        out.into_bytes()
    }
}

fn prefix(ns: &str) -> &'static str {
    match ns {
        NS_W => "w",
        NS_P => "p",
        NS_A => "a",
        NS_PIC => "pic",
        NS_WP => "wp",
        NS_R => "r",
        NS_XML => "xml",
        // The spreadsheet, relationship and content type parts use the default namespace,
        // and a diagram has none.
        _ => "",
    }
}

fn collect_ns(el: &El, used: &mut BTreeSet<&'static str>) {
    used.insert(el.ns);
    for (ns, _, _) in &el.attrs {
        used.insert(ns);
    }
    for child in &el.children {
        if let Item::El(child) = child {
            collect_ns(child, used);
        }
    }
}

fn write_name(ns: &str, name: &str, out: &mut String) {
    let prefix = prefix(ns);
    if !prefix.is_empty() {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(name);
}

fn write_el(el: &El, declare: Option<&BTreeSet<&'static str>>, out: &mut String) {
    out.push('<');
    write_name(el.ns, &el.name, out);
    if let Some(used) = declare {
        for ns in used {
            if ns.is_empty() || *ns == NS_XML {
                continue;
            }
            let prefix = prefix(ns);
            out.push_str(" xmlns");
            if !prefix.is_empty() {
                out.push(':');
                out.push_str(prefix);
            }
            out.push_str("=\"");
            out.push_str(ns);
            out.push('"');
        }
    }
    for (ns, name, value) in &el.attrs {
        out.push(' ');
        write_name(ns, name, out);
        out.push_str("=\"");
        escape(value, true, out);
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    for child in &el.children {
        match child {
            Item::El(child) => write_el(child, None, out),
            Item::Text(text) => escape(text, false, out),
        }
    }
    out.push_str("</");
    write_name(el.ns, &el.name, out);
    out.push('>');
}

fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}
