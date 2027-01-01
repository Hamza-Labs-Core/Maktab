//! XML in and out of the template cleaner.
//!
//! Input is read by a real parser with namespaces. A document type declaration, an
//! undeclared prefix, a document nested too deeply or one with too many nodes is refused.
//! Output is written from an owned tree, so nothing of the source text survives on its
//! own: no comments, processing instructions, unused namespaces or original quoting.

use super::{invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::drive) const NS_W: &str =
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(super) const NS_X: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub(super) const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
pub(super) const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub(super) const NS_PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
pub(super) const NS_WP: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
pub(super) const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub(super) const NS_MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
pub(in crate::drive) const NS_REL: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships";
pub(in crate::drive) const NS_CT: &str =
    "http://schemas.openxmlformats.org/package/2006/content-types";
pub(super) const NS_XML: &str = "http://www.w3.org/XML/1998/namespace";
/// Word's shapes and groups of shapes, which hold text boxes.
pub(super) const NS_WPS: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
pub(super) const NS_WPG: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup";
/// Every Office extension vocabulary lives under this root.
pub(super) const NS_MS_OFFICE: &str = "http://schemas.microsoft.com/office/";
/// The Strict variant of every Office vocabulary.
const NS_STRICT: &str = "http://purl.oclc.org/ooxml/";

const MAX_NODES: u32 = 2_000_000;
/// Deeper nesting than any real document; it also bounds the cleaner's own recursion.
const MAX_DEPTH: usize = 128;

/// The text of a UTF-8 XML part. Any other encoding is refused, as is a declaration
/// that names one: a reader that believed it would see other text.
fn text(bytes: &[u8]) -> Result<&str, DriveError> {
    if bytes.starts_with(&[0xFE, 0xFF]) || bytes.starts_with(&[0xFF, 0xFE]) {
        return Err(refuse(TemplateRefusal::TextEncoding));
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| refuse(TemplateRefusal::TextEncoding))?;
    if let Some(declaration) = text.strip_prefix("<?xml") {
        let declaration = &declaration[..declaration.find("?>").ok_or_else(invalid)?];
        if let Some(at) = declaration.find("encoding") {
            let value = declaration[at + "encoding".len()..]
                .trim_start()
                .strip_prefix('=')
                .ok_or_else(invalid)?
                .trim_start();
            let quote = value
                .chars()
                .next()
                .filter(|quote| matches!(quote, '"' | '\''))
                .ok_or_else(invalid)?;
            let value = value[1..].split(quote).next().unwrap_or_default();
            if !value.eq_ignore_ascii_case("utf-8") && !value.eq_ignore_ascii_case("utf8") {
                return Err(refuse(TemplateRefusal::TextEncoding));
            }
        }
    }
    Ok(text)
}

/// Parse a UTF-8 XML part that holds no alternative content: an Office part has been
/// through [`resolve_alternatives`] first.
pub(super) fn parse(bytes: &[u8]) -> Result<Document<'_>, DriveError> {
    let doc = parse_any(bytes)?;
    if doc.descendants().any(|n| n.is_element() && ns(n) == NS_MC) {
        return Err(refuse(TemplateRefusal::Unknown));
    }
    Ok(doc)
}

/// Parse a UTF-8 XML part, alternative content included, within the limits of this module.
pub(in crate::drive) fn parse_any(bytes: &[u8]) -> Result<Document<'_>, DriveError> {
    let text = text(bytes)?;
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, options).map_err(|_| invalid())?;
    if doc.descendants().any(|n| {
        n.is_element()
            && (ns(n).starts_with(NS_STRICT)
                || n.attributes()
                    .any(|a| a.namespace().is_some_and(|ns| ns.starts_with(NS_STRICT))))
    }) {
        return Err(refuse(TemplateRefusal::StrictFormat));
    }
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

    /// The first child element named `name`.
    pub fn child(&self, name: &str) -> Option<&El> {
        self.children.iter().find_map(|c| match c {
            Item::El(el) if el.name == name => Some(el),
            _ => None,
        })
    }

    /// The value of the attribute `name`, in any namespace.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(_, key, _)| key == name)
            .map(|(_, _, value)| value.as_str())
    }

    /// All the text inside.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for child in &self.children {
            match child {
                Item::Text(text) => out.push_str(text),
                Item::El(el) => out.push_str(&el.text()),
            }
        }
        out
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
        NS_WPS => "wps",
        NS_WPG => "wpg",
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

// ---------------------------------------------------------------------------
// Alternative content
// ---------------------------------------------------------------------------

/// Write the part again with every `mc:AlternateContent` replaced by the branch Office
/// shows, so that every later check sees what is shown, wherever the wrapper stood: around
/// a run, inside its properties, around a style, a row or a column.
///
/// Office takes the first `Choice` whose required vocabularies it knows, and otherwise the
/// `Fallback`. Only that branch is kept, and it is cleaned like any other content. Another
/// reader can take another branch, so the branches must show the same: when one is empty
/// and another is not, or their text differs, the person who made the file may have seen
/// something else than what Office shows. That is refused.
pub(super) fn resolve_alternatives(bytes: &[u8]) -> Result<Vec<u8>, DriveError> {
    let doc = parse_any(bytes)?;
    if !doc.descendants().any(|n| {
        n.is_element() && (ns(n) == NS_MC || n.attributes().any(|a| a.namespace() == Some(NS_MC)))
    }) {
        return Ok(bytes.to_vec());
    }
    let mut prefixes = BTreeMap::new();
    let mut body = String::new();
    write_resolved(doc.root_element(), &mut prefixes, &mut body)?;
    // The root is the first element written: its namespaces are declared on it.
    let end = body.find(['>', '/', ' ']).ok_or_else(invalid)?;
    let mut declarations = String::new();
    for (namespace, prefix) in &prefixes {
        declarations.push_str(&format!(" xmlns:{prefix}=\"{namespace}\""));
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    out.push_str(&body[..end]);
    out.push_str(&declarations);
    out.push_str(&body[end..]);
    Ok(out.into_bytes())
}

/// The vocabularies Office knows, and so takes a `Choice` that requires them. Any other,
/// even at an Office address, is unknown to it: it shows the `Fallback`.
const OFFICE_KNOWS: [&str; 62] = [
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "http://schemas.openxmlformats.org/presentationml/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/picture",
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/chart",
    "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/diagram",
    "http://schemas.openxmlformats.org/drawingml/2006/lockedCanvas",
    "http://schemas.openxmlformats.org/drawingml/2006/compatibility",
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://schemas.openxmlformats.org/officeDocument/2006/math",
    "http://schemas.openxmlformats.org/officeDocument/2006/sharedTypes",
    "http://schemas.openxmlformats.org/officeDocument/2006/bibliography",
    "http://schemas.openxmlformats.org/schemaLibrary/2006/main",
    "http://schemas.openxmlformats.org/markup-compatibility/2006",
    "urn:schemas-microsoft-com:vml",
    "urn:schemas-microsoft-com:office:office",
    "urn:schemas-microsoft-com:office:word",
    "urn:schemas-microsoft-com:office:excel",
    "urn:schemas-microsoft-com:office:powerpoint",
    "http://schemas.microsoft.com/office/word/2006/wordml",
    "http://schemas.microsoft.com/office/word/2010/wordml",
    "http://schemas.microsoft.com/office/word/2012/wordml",
    "http://schemas.microsoft.com/office/word/2015/wordml/symex",
    "http://schemas.microsoft.com/office/word/2016/wordml/cid",
    "http://schemas.microsoft.com/office/word/2018/wordml",
    "http://schemas.microsoft.com/office/word/2018/wordml/cex",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingInk",
    "http://schemas.microsoft.com/office/drawing/2010/main",
    "http://schemas.microsoft.com/office/drawing/2012/main",
    "http://schemas.microsoft.com/office/drawing/2014/main",
    "http://schemas.microsoft.com/office/drawing/2016/11/main",
    "http://schemas.microsoft.com/office/drawing/2017/decorative",
    "http://schemas.microsoft.com/office/drawing/2016/SVG/main",
    "http://schemas.microsoft.com/office/drawing/2016/ink",
    "http://schemas.microsoft.com/office/drawing/2017/model3d",
    "http://schemas.microsoft.com/office/drawing/2007/8/2/chart",
    "http://schemas.microsoft.com/office/drawing/2012/chart",
    "http://schemas.microsoft.com/office/drawing/2014/chart",
    "http://schemas.microsoft.com/office/drawing/2014/chartex",
    "http://schemas.microsoft.com/office/drawing/2010/diagram",
    "http://schemas.microsoft.com/office/drawing/2008/diagram",
    "http://schemas.microsoft.com/office/drawing/2010/slicer",
    "http://schemas.microsoft.com/office/powerpoint/2010/main",
    "http://schemas.microsoft.com/office/powerpoint/2012/main",
    "http://schemas.microsoft.com/office/powerpoint/2015/main",
    "http://schemas.microsoft.com/office/powerpoint/2017/10/main",
    "http://schemas.microsoft.com/office/powerpoint/2018/8/main",
    "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main",
    "http://schemas.microsoft.com/office/spreadsheetml/2009/9/ac",
    "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main",
    "http://schemas.microsoft.com/office/spreadsheetml/2010/11/ac",
    "http://schemas.microsoft.com/office/spreadsheetml/2014/revision",
    "http://schemas.microsoft.com/office/spreadsheetml/2015/revision2",
    "http://schemas.microsoft.com/office/spreadsheetml/2016/revision3",
];

/// Word 2010's relative positions, which Word writes with a plain copy for older readers.
const NS_WP14: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing";

/// Whether Office knows the vocabulary named by `prefix` where `node` stands.
fn office_knows(node: Node<'_, '_>, prefix: &str) -> bool {
    node.lookup_namespace_uri(Some(prefix))
        .is_some_and(|uri| OFFICE_KNOWS.contains(&uri))
}

/// The branch of an `AlternateContent` Office shows: the first `Choice` whose required
/// vocabularies it knows, else the `Fallback`, else none.
fn office_branch<'a, 'i>(node: Node<'a, 'i>) -> Result<Option<Node<'a, 'i>>, DriveError> {
    let mut taken = None;
    for branch in node.children() {
        if branch.is_text() && !branch.text().unwrap_or_default().trim().is_empty() {
            return Err(invalid());
        }
        if !branch.is_element() {
            continue;
        }
        if ns(branch) != NS_MC {
            return Err(invalid());
        }
        match branch.tag_name().name() {
            "Choice" => {
                let requires = branch.attribute("Requires").ok_or_else(invalid)?;
                if taken.is_none()
                    && requires
                        .split_ascii_whitespace()
                        .all(|p| office_knows(branch, p))
                {
                    taken = Some(branch);
                }
            }
            "Fallback" => {
                if taken.is_none() {
                    taken = Some(branch);
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(taken)
}

/// The text a branch shows, without spaces: what its text elements hold, not the numbers
/// and names that place a shape; inside a nested `AlternateContent`, only what Office shows.
fn branch_text(branch: Node<'_, '_>, out: &mut String) -> Result<(), DriveError> {
    for node in branch.children() {
        if is(node, NS_MC, "AlternateContent") {
            if let Some(inner) = office_branch(node)? {
                branch_text(inner, out)?;
            }
        } else if node.is_element() {
            if matches!(
                node.tag_name().name(),
                "t" | "delText" | "instrText" | "delInstrText"
            ) {
                out.extend(
                    node.descendants()
                        .filter(Node::is_text)
                        .flat_map(|n| n.text().unwrap_or_default().chars())
                        .filter(|c| !c.is_whitespace()),
                );
            } else {
                branch_text(node, out)?;
            }
        }
    }
    Ok(())
}

fn chosen<'a, 'i>(node: Node<'a, 'i>) -> Result<Option<Node<'a, 'i>>, DriveError> {
    let taken = office_branch(node)?;
    let branches: Vec<Node<'a, 'i>> = node.children().filter(Node::is_element).collect();
    if branches.len() > 1 {
        let empty = |b: &Node<'_, '_>| !b.children().any(|c| c.is_element());
        let text = |b: Node<'_, '_>| -> Result<String, DriveError> {
            let mut out = String::new();
            branch_text(b, &mut out)?;
            Ok(out)
        };
        let first = text(branches[0])?;
        let mut differ = false;
        for branch in &branches {
            differ |= empty(branch) != empty(&branches[0]) || text(*branch)? != first;
        }
        if differ {
            // Word writes an old copy of each shape for Word 2007 next to it, and the copy
            // can differ a little. Only the shape is kept, and it is cleaned.
            let old_copy = |b: &Node<'_, '_>| {
                b.tag_name().name() == "Fallback"
                    && b.children()
                        .filter(Node::is_element)
                        .all(|c| c.descendants().any(|d| is(d, NS_W, "pict")))
            };
            let shape =
                taken.is_some_and(|t| t.descendants().any(|d| ns(d) == NS_WPS || ns(d) == NS_WPG));
            if !(shape && branches.iter().all(|b| Some(*b) == taken || old_copy(b))) {
                return Err(refuse(TemplateRefusal::Versions));
            }
        }
    }
    // Word 2010 places a shape by a share of the page, and writes the same place in plain
    // numbers for older readers. The share is left out of a template, so the plain copy
    // stands in for it, when the share keeps the shape within what it is placed against.
    if let Some(choice) = taken.filter(|t| t.tag_name().name() == "Choice") {
        let positions: Vec<Node<'_, '_>> = choice.children().filter(Node::is_element).collect();
        let relative = !positions.is_empty()
            && positions
                .iter()
                .all(|p| is(*p, NS_WP, "positionH") || is(*p, NS_WP, "positionV"))
            && positions
                .iter()
                .flat_map(|p| p.children().filter(Node::is_element))
                .all(|c| ns(c) == NS_WP14);
        if relative {
            for share in positions
                .iter()
                .flat_map(|p| p.children().filter(Node::is_element))
            {
                let value: f64 = share
                    .text()
                    .unwrap_or_default()
                    .trim()
                    .parse()
                    .map_err(|_| invalid())?;
                if !(0.0..=100_000.0).contains(&value) {
                    return Err(refuse(TemplateRefusal::Versions));
                }
            }
            let fallback = branches
                .iter()
                .find(|b| b.tag_name().name() == "Fallback")
                .ok_or_else(|| refuse(TemplateRefusal::Versions))?;
            let names = |b: Node<'_, '_>| -> Vec<String> {
                b.children()
                    .filter(Node::is_element)
                    .map(|c| format!("{}|{}", ns(c), c.tag_name().name()))
                    .collect()
            };
            if names(*fallback) != names(choice) {
                return Err(refuse(TemplateRefusal::Versions));
            }
            return Ok(Some(*fallback));
        }
    }
    Ok(taken)
}

fn qualified(namespace: &str, name: &str, prefixes: &mut BTreeMap<String, String>) -> String {
    if namespace.is_empty() {
        return name.to_owned();
    }
    if namespace == NS_XML {
        return format!("xml:{name}");
    }
    let next = format!("n{}", prefixes.len());
    let prefix = prefixes.entry(namespace.to_owned()).or_insert(next);
    format!("{prefix}:{name}")
}

fn write_resolved(
    node: Node<'_, '_>,
    prefixes: &mut BTreeMap<String, String>,
    out: &mut String,
) -> Result<(), DriveError> {
    if ns(node) == NS_MC {
        if node.tag_name().name() != "AlternateContent" {
            return Err(refuse(TemplateRefusal::Unknown));
        }
        if let Some(branch) = chosen(node)? {
            for child in branch.children() {
                write_child(child, prefixes, out)?;
            }
        }
        return Ok(());
    }
    let name = qualified(ns(node), node.tag_name().name(), prefixes);
    out.push('<');
    out.push_str(&name);
    for attribute in node.attributes() {
        let namespace = attribute.namespace().unwrap_or("");
        if namespace == NS_MC {
            // `Ignorable` names vocabularies that are left out anyway. Content that Office
            // must understand, or must process inside an unknown element, is not judged.
            if attribute.name() != "Ignorable" {
                return Err(refuse(TemplateRefusal::Unknown));
            }
            continue;
        }
        out.push(' ');
        out.push_str(&qualified(namespace, attribute.name(), prefixes));
        out.push_str("=\"");
        escape(attribute.value(), true, out);
        out.push('"');
    }
    out.push('>');
    for child in node.children() {
        write_child(child, prefixes, out)?;
    }
    out.push_str("</");
    out.push_str(&name);
    out.push('>');
    Ok(())
}

fn write_child(
    child: Node<'_, '_>,
    prefixes: &mut BTreeMap<String, String>,
    out: &mut String,
) -> Result<(), DriveError> {
    if child.is_element() {
        write_resolved(child, prefixes, out)
    } else {
        if child.is_text() {
            escape(child.text().unwrap_or_default(), false, out);
        }
        Ok(())
    }
}
