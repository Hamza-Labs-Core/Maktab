//! Rosoom diagrams (`<mxfile>`), rebuilt from the cells that are shown.
//!
//! Who made the file, in which program and when is dropped with every attribute that is
//! not on the list. A hidden layer, group or shape goes with everything inside it. Labels
//! may hold simple HTML, which is rebuilt tag by tag.

use super::color::{self, blends, Rgb, WHITE};
use super::xml::{self, flag, ns, El, Item};
use super::{invalid, refuse};
use crate::drive::DriveError;
use base64::Engine as _;
use maktab_protocol::drive::TemplateRefusal;
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};

const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;

const MODEL_ATTRS: &[&str] = &[
    "dx",
    "dy",
    "grid",
    "gridSize",
    "guides",
    "tooltips",
    "connect",
    "arrows",
    "fold",
    "page",
    "pageScale",
    "pageWidth",
    "pageHeight",
    "math",
    "shadow",
    "background",
    "adaptiveColors",
];
const CELL_ATTRS: &[&str] = &[
    "id",
    "value",
    "style",
    "vertex",
    "edge",
    "parent",
    "source",
    "target",
    "visible",
    "connectable",
    "collapsed",
];
const GEOMETRY_ATTRS: &[&str] = &["x", "y", "width", "height", "relative", "as"];
/// Style settings that draw a shape. Others, such as links, remote pictures and custom
/// data, are dropped.
const STYLE_KEYS: &[&str] = &[
    "shape",
    "rounded",
    "arcSize",
    "absoluteArcSize",
    "whiteSpace",
    "html",
    "fillColor",
    "strokeColor",
    "strokeWidth",
    "gradientColor",
    "gradientDirection",
    "dashed",
    "dashPattern",
    "fontSize",
    "fontColor",
    "fontFamily",
    "fontStyle",
    "align",
    "verticalAlign",
    "labelPosition",
    "verticalLabelPosition",
    "labelBackgroundColor",
    "labelBorderColor",
    "spacing",
    "spacingTop",
    "spacingBottom",
    "spacingLeft",
    "spacingRight",
    "direction",
    "rotation",
    "flipH",
    "flipV",
    "shadow",
    "glass",
    "sketch",
    "opacity",
    "fillOpacity",
    "strokeOpacity",
    "textOpacity",
    "aspect",
    "fixedSize",
    "perimeter",
    "perimeterSpacing",
    "perimeterMargin",
    "edgeStyle",
    "elbow",
    "curved",
    "orthogonalLoop",
    "jettySize",
    "segment",
    "startArrow",
    "endArrow",
    "startFill",
    "endFill",
    "startSize",
    "endSize",
    "entryX",
    "entryY",
    "entryDx",
    "entryDy",
    "entryPerimeter",
    "exitX",
    "exitY",
    "exitDx",
    "exitDy",
    "exitPerimeter",
    "container",
    "collapsible",
    "recursiveResize",
    "childLayout",
    "horizontal",
    "horizontalStack",
    "startSize",
    "stackLayout",
    "swimlaneFillColor",
    "swimlaneLine",
    "points",
    "size",
    "noLabel",
    "textDirection",
    "overflow",
    "resizable",
    "rotatable",
    "movable",
    "connectable",
    "part",
    "fillStyle",
    "boundedLbl",
    "backgroundOutline",
    "position",
    "darkOpacity",
    "darkOpacity2",
    "double",
    "indent",
    "shapePadding",
    "autosize",
    "resizeParent",
    "resizeParentMax",
    "resizeLast",
    "expand",
    "marginBottom",
    "marginTop",
    "marginLeft",
    "marginRight",
    "collapsed",
    "strokeLinecap",
    "strokeLinejoin",
    "jumpStyle",
    "jumpSize",
    "deletable",
    "editable",
    "bendable",
];

pub(super) fn clean(raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let doc = xml::parse(raw)?;
    let root = doc.root_element();
    let mut file = El::new("", "mxfile");
    match root.tag_name().name() {
        "mxGraphModel" if ns(root).is_empty() => {
            let mut page = El::new("", "diagram").attr("id", "page-1");
            page.push(model(root)?);
            file.push(page);
        }
        "mxfile" if ns(root).is_empty() => {
            for (at, page) in root.children().filter(Node::is_element).enumerate() {
                if !plain(page, "diagram") {
                    return Err(invalid());
                }
                let mut clean = El::new("", "diagram").attr("id", format!("page-{}", at + 1));
                if let Some(name) = page.attribute("name") {
                    clean = clean.attr("name", name);
                }
                let inner = page.children().find(Node::is_element);
                clean.push(match inner {
                    Some(inner) if plain(inner, "mxGraphModel") => model(inner)?,
                    Some(_) => return Err(invalid()),
                    None => {
                        let text = unpack(page.text().unwrap_or_default())?;
                        let packed = xml::parse(&text)?;
                        if !plain(packed.root_element(), "mxGraphModel") {
                            return Err(invalid());
                        }
                        model(packed.root_element())?
                    }
                });
                file.push(clean);
            }
        }
        _ => return Err(invalid()),
    }
    if file.children.is_empty() {
        return Err(invalid());
    }
    Ok(file.to_part())
}

fn plain(node: Node<'_, '_>, name: &str) -> bool {
    xml::is(node, "", name)
}

/// A packed page: percent-encoded XML, deflated, in base64.
fn unpack(text: &str) -> Result<Vec<u8>, DriveError> {
    let packed: String = text.split_whitespace().collect();
    let packed = base64::engine::general_purpose::STANDARD
        .decode(packed)
        .map_err(|_| invalid())?;
    let encoded = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, MAX_PAGE_BYTES)
        .map_err(|_| invalid())?;
    let mut out = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while let Some(&byte) = encoded.get(at) {
        if byte == b'%' {
            let digits = encoded.get(at + 1..at + 3).ok_or_else(invalid)?;
            let digits = std::str::from_utf8(digits).map_err(|_| invalid())?;
            out.push(u8::from_str_radix(digits, 16).map_err(|_| invalid())?);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    Ok(out)
}

/// The listed attributes of `node`; any other one is left out.
fn copy(node: Node<'_, '_>, allowed: &[&str]) -> El {
    let name = node.tag_name().name();
    let mut el = El::new("", name);
    for attribute in node.attributes() {
        if attribute.namespace().is_none() && allowed.contains(&attribute.name()) {
            el = el.attr(attribute.name(), attribute.value());
        }
    }
    el
}

fn model(node: Node<'_, '_>) -> Result<El, DriveError> {
    let mut out = copy(node, MODEL_ATTRS);
    let page = node
        .attribute("background")
        .and_then(color::hex)
        .unwrap_or(WHITE);
    let mut cells = Vec::new();
    for root in node.children().filter(Node::is_element) {
        if !plain(root, "root") {
            return Err(invalid());
        }
        for entry in root.children().filter(Node::is_element) {
            cells.push(cell(entry, page)?);
        }
    }

    // A cell goes when it, or anything it sits in, is not shown. A folded container shows
    // itself and hides what it holds.
    let mut parents = BTreeMap::new();
    let mut hidden = BTreeSet::new();
    let mut folded = BTreeSet::new();
    for cell in &cells {
        if let Some(id) = &cell.id {
            if parents
                .insert(id.as_str(), cell.parent.as_deref())
                .is_some()
            {
                return Err(invalid());
            }
            if cell.hidden {
                hidden.insert(id.as_str());
            }
            if cell.folded {
                folded.insert(id.as_str());
            }
        }
    }
    let inside_folded = |id: Option<&str>| {
        let mut at = id.and_then(|id| parents.get(id).copied().flatten());
        for _ in 0..=parents.len() {
            let Some(id) = at else { return false };
            if folded.contains(id) {
                return true;
            }
            at = parents.get(id).copied().flatten();
        }
        true
    };
    let gone = |id: Option<&str>| {
        let mut at = id;
        for _ in 0..=parents.len() {
            let Some(id) = at else { return false };
            if hidden.contains(id) {
                return true;
            }
            at = parents.get(id).copied().flatten();
        }
        // A cell that contains itself.
        true
    };
    let mut root = El::new("", "root");
    for cell in &cells {
        if cell.hidden
            || gone(cell.id.as_deref())
            || gone(cell.parent.as_deref())
            || inside_folded(cell.id.as_deref())
            || cell.parent.as_deref().is_some_and(|p| folded.contains(p))
        {
            continue;
        }
        let mut el = cell.el.clone();
        el.attrs.retain(|(_, key, value)| {
            !matches!(key.as_str(), "source" | "target") || !gone(Some(value))
        });
        root.push(el);
    }
    out.push(root);
    Ok(out)
}

struct Cell {
    id: Option<String>,
    parent: Option<String>,
    hidden: bool,
    folded: bool,
    el: El,
}

fn cell(entry: Node<'_, '_>, page: Rgb) -> Result<Cell, DriveError> {
    // Custom data wraps the cell and holds its label and ID. Only those two are kept.
    let (node, label, id) = match entry.tag_name().name() {
        "mxCell" if ns(entry).is_empty() => {
            (entry, entry.attribute("value"), entry.attribute("id"))
        }
        "object" | "UserObject" if ns(entry).is_empty() => {
            let mut inner = entry.children().filter(Node::is_element);
            let node = inner.next().filter(|n| plain(*n, "mxCell"));
            let node = node.ok_or_else(invalid)?;
            if inner.next().is_some() {
                return Err(invalid());
            }
            (node, entry.attribute("label"), entry.attribute("id"))
        }
        _ => return Err(invalid()),
    };
    let (style, label_is_hidden, behind) = style(node.attribute("style").unwrap_or_default(), page);
    let mut el = El::new("", "mxCell");
    for attribute in node.attributes() {
        let key = attribute.name();
        if attribute.namespace().is_some() || !CELL_ATTRS.contains(&key) {
            return Err(invalid());
        }
        if !matches!(key, "id" | "value" | "style" | "visible") {
            el = el.attr(key, attribute.value());
        }
    }
    if let Some(id) = id {
        el = el.attr("id", id);
    }
    if let Some(label) = label.filter(|_| !label_is_hidden) {
        el = el.attr("value", html(label, behind)?);
    }
    let folded = flag(node, "collapsed")? == Some(true);
    if !style.is_empty() {
        el = el.attr("style", style);
    }
    for part in node.children().filter(Node::is_element) {
        if !plain(part, "mxGeometry") {
            return Err(invalid());
        }
        el.push(geometry(part)?);
    }
    Ok(Cell {
        id: id.map(str::to_owned),
        parent: node.attribute("parent").map(str::to_owned),
        hidden: flag(node, "visible")? == Some(false),
        folded,
        el,
    })
}

fn geometry(node: Node<'_, '_>) -> Result<El, DriveError> {
    if !ns(node).is_empty()
        || !matches!(
            node.tag_name().name(),
            "mxGeometry" | "mxPoint" | "mxRectangle" | "Array"
        )
    {
        return Err(invalid());
    }
    let mut el = copy(node, GEOMETRY_ATTRS);
    for part in node.children().filter(Node::is_element) {
        el.children.push(Item::El(geometry(part)?));
    }
    Ok(el)
}

/// The kept style settings, and whether they hide the label: switched off, transparent, too
/// small, without a colour, or the colour of its fill.
fn style(style: &str, page: Rgb) -> (String, bool, Rgb) {
    let mut out = String::new();
    let mut hidden = false;
    let mut font = None;
    let mut fill = None;
    let mut label_fill = None;
    let safe = |value: &str| {
        !value.contains(':')
            && !value.contains('/')
            && value.chars().count() <= 120
            && !value.contains(['<', '>', '"'])
    };
    for setting in style.split(';').filter(|s| !s.trim().is_empty()) {
        match setting.split_once('=') {
            Some((key, value)) => {
                let (key, value) = (key.trim(), value.trim());
                let zero = value.parse::<f64>().is_ok_and(|v| v <= 0.0);
                let small = |least: f64| value.parse::<f64>().is_ok_and(|v| v < least);
                hidden |= key == "noLabel" && !zero;
                hidden |= matches!(key, "opacity" | "textOpacity") && small(10.0);
                hidden |= key == "fontSize" && small(3.0);
                match key {
                    "fontColor" if value.eq_ignore_ascii_case("none") => hidden = true,
                    "fontColor" => font = color::hex(value),
                    "fillColor" => fill = color::hex(value),
                    "labelBackgroundColor" => label_fill = color::hex(value),
                    _ => {}
                }
                if STYLE_KEYS.contains(&key) && safe(value) {
                    out.push_str(&format!("{key}={value};"));
                }
            }
            // The name of a built-in shape, such as `ellipse` or `text`.
            None => {
                let name = setting.trim();
                if name.len() <= 40 && name.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    out.push_str(&format!("{name};"));
                }
            }
        }
    }
    let behind = label_fill.or(fill).unwrap_or(page);
    if font.is_some_and(|f| blends(f, behind)) {
        hidden = true;
    }
    (out, hidden, behind)
}

/// Rebuild the HTML of a label from tags and text properties that only format it.
fn html(label: &str, behind: Rgb) -> Result<String, DriveError> {
    const TAGS: &[&str] = &[
        "b",
        "i",
        "u",
        "s",
        "br",
        "div",
        "p",
        "span",
        "font",
        "sub",
        "sup",
        "ul",
        "ol",
        "li",
        "table",
        "tbody",
        "thead",
        "tr",
        "td",
        "th",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "strong",
        "em",
        "strike",
        "pre",
        "code",
        "blockquote",
    ];
    let mut out = String::new();
    let mut rest = label;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            let end = comment.find("-->").ok_or_else(invalid)?;
            rest = &comment[end + 3..];
            continue;
        }
        let body = &rest[1..];
        let closing = body.starts_with('/');
        let body = body.strip_prefix('/').unwrap_or(body);
        let length = body.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if length == 0 {
            // A plain "less than", as in `5 < 7`.
            out.push_str("&lt;");
            rest = &rest[1..];
            continue;
        }
        let name = body[..length].to_ascii_lowercase();
        let (attributes, after) = html_attributes(&body[length..])?;
        rest = after;
        if name == "a" {
            continue;
        }
        if !TAGS.contains(&name.as_str()) {
            return Err(invalid());
        }
        out.push('<');
        if closing {
            out.push('/');
        }
        out.push_str(&name);
        for (key, value) in attributes {
            match key.as_str() {
                "style" => {
                    let css = css(&value, behind)?;
                    if !css.is_empty() {
                        out.push_str(&format!(" style=\"{css}\""));
                    }
                }
                "hidden" => return Err(refuse(TemplateRefusal::LabelFormatting)),
                "color" if color::hex(&value).is_some_and(|c| blends(c, behind)) => {
                    return Err(refuse(TemplateRefusal::LabelFormatting));
                }
                "size" if value.trim().parse::<f64>().is_ok_and(|v| v < 1.0) => {
                    return Err(refuse(TemplateRefusal::LabelFormatting));
                }
                "color" | "size" | "face" | "align" | "dir"
                    if value
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '#' | ' ' | '-' | ',')) =>
                {
                    out.push_str(&format!(" {key}=\"{value}\""));
                }
                _ => {}
            }
        }
        out.push('>');
    }
    out.push_str(rest);
    Ok(out)
}

type Attributes = Vec<(String, String)>;

/// The attributes of a tag, and what follows its `>`.
fn html_attributes(mut rest: &str) -> Result<(Attributes, &str), DriveError> {
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(after) = rest.strip_prefix('>') {
            return Ok((out, after));
        }
        let length = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/'))
            .ok_or_else(invalid)?;
        if length == 0 {
            return Err(invalid());
        }
        let key = rest[..length].to_ascii_lowercase();
        rest = rest[length..].trim_start();
        let mut value = String::new();
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (body, end) = match quote {
                Some(quote) => (&after[1..], after[1..].find(quote).ok_or_else(invalid)?),
                None => (
                    after,
                    after
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .ok_or_else(invalid)?,
                ),
            };
            value = body[..end].to_owned();
            rest = &body[end + usize::from(quote.is_some())..];
        }
        out.push((key, value));
    }
}

/// Text formatting of a `style` attribute. Anything that could hide text is refused.
fn css(style: &str, behind: Rgb) -> Result<String, DriveError> {
    const KEEP: &[&str] = &[
        "color",
        "background-color",
        "font-size",
        "font-family",
        "font-weight",
        "font-style",
        "text-align",
        "text-decoration",
        "direction",
        "line-height",
        "white-space",
        "border-color",
    ];
    let mut out = String::new();
    // Entities would let a value say something else than it shows here.
    if style.contains('&') {
        return Err(invalid());
    }
    for rule in style.split(';').filter(|r| !r.trim().is_empty()) {
        let (key, value) = rule.split_once(':').ok_or_else(invalid)?;
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
        let zero = digits.parse::<f64>().is_ok_and(|v| v <= 0.0);
        // Settings that move, clip, shrink or fade text could hide it: they are refused
        // rather than judged. Settings that only describe a box are left out.
        const LAYOUT: &[&str] = &[
            "margin",
            "margin-top",
            "margin-bottom",
            "margin-left",
            "margin-right",
            "padding",
            "padding-top",
            "padding-bottom",
            "padding-left",
            "padding-right",
            "width",
            "min-width",
            "vertical-align",
            "text-transform",
            "letter-spacing",
            "word-wrap",
            "overflow-wrap",
            "word-break",
            "font-variant",
            "text-decoration-line",
            "border",
            "border-width",
            "border-style",
            "list-style-type",
            "unicode-bidi",
        ];
        let transparent = value.eq_ignore_ascii_case("transparent")
            || value.to_ascii_lowercase().starts_with("rgba")
            || value.to_ascii_lowercase().starts_with("hsla");
        let negative = value.trim_start().starts_with('-');
        if !KEEP.contains(&key.as_str()) && !LAYOUT.contains(&key.as_str()) {
            return Err(refuse(TemplateRefusal::LabelFormatting));
        }
        if (zero && key == "font-size")
            || (key == "color" && transparent)
            || (key == "color" && color::hex(value).is_some_and(|c| blends(c, behind)))
            || (key.starts_with("margin") && negative)
            || (key == "letter-spacing" && negative)
        {
            return Err(refuse(TemplateRefusal::LabelFormatting));
        }
        if key == "font-size" {
            let size = digits.parse::<f64>().unwrap_or(12.0);
            if size < 3.0 {
                return Err(refuse(TemplateRefusal::LabelFormatting));
            }
        }
        let safe = value.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '#' | ' ' | '-' | ',' | '.' | '%' | '(' | ')')
        });
        if KEEP.contains(&key.as_str()) && safe && !value.contains("url") {
            out.push_str(&format!("{key}:{value};"));
        }
    }
    Ok(out)
}
