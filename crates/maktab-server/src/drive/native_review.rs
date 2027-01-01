//! Checks an original DOCX that somebody wants to share, without trusting what the browser
//! says about it.
//!
//! The browser and the preview's Worker describe an original with `nativeSource` and
//! `inspectSource` in `crates/maktab-web/js/live-files.mjs`: its visible paragraphs and cells
//! as JSON, and a manifest digest over the file, its sorted part names and that JSON. This
//! module derives the same bytes and digests from the package alone.
//! `tests/native_review.rs` compares the two readers.
//!
//! It is a pure function of the bytes. It opens no connection, follows no external link,
//! stores nothing and logs nothing, and its errors carry no content. A file that passes has
//! not been scanned for malware, and its format is no promise that it is harmless.
//!
//! Where the two readers could understand a file differently, this one refuses it: document
//! types, encodings other than UTF-8, Strict Open XML, a WordprocessingML prefix other than
//! `w`, line breaks that an XML parser would normalize, a `gridSpan` that is not a whole
//! number, and a comment at the end of the archive. Only DOCX is supported.

use super::template_sanitize::xml::{parse_any, NS_CT, NS_REL, NS_W};
use maktab_collab::preservation::{
    inventory::{sha256_bytes, SandboxBudgets},
    zip_sandbox::read_zip_archive,
};
use maktab_protocol::collab::{CollabError, Digest};
use roxmltree::{Attribute, Node};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The largest original, and the most that all its parts may unpack to together, as in the
/// Worker.
pub const MAX_BYTES: usize = 25_000_000;
/// The most paragraphs, tables and cells of a shared document.
pub const MAX_NODES: usize = 50_000;
const MAX_ENTRIES: usize = 20_000;

const TYPES: &str = "[Content_Types].xml";
const MAIN_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeReviewError {
    /// The file, what it unpacks to or its number of parts or paragraphs is over a limit.
    TooLarge,
    /// This is not a whole, well-formed DOCX package.
    Unreadable,
    /// The browser could read this file differently.
    Ambiguous,
    /// The file is not the one that the digests name.
    Mismatch,
}
use NativeReviewError::{Ambiguous, Mismatch, TooLarge, Unreadable};
type Result<T> = std::result::Result<T, NativeReviewError>;

impl fmt::Display for NativeReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TooLarge => "the original is too large",
            Unreadable => "the original is not a readable DOCX",
            Ambiguous => "the original has markup that readers understand differently",
            Mismatch => "the original does not match its digests",
        })
    }
}
impl std::error::Error for NativeReviewError {}

/// What the package itself says. Its `Debug` shows no content.
pub struct NativeReview {
    /// The visible document as the browser writes it: `{"app":"nosos","nodes":[...]}`.
    pub document: Vec<u8>,
    /// The name of every part, in the order of JavaScript's `sort()`.
    pub parts: Vec<String>,
    pub source: Digest,
    pub manifest: Digest,
}

impl fmt::Debug for NativeReview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeReview")
            .field("document_bytes", &self.document.len())
            .field("parts", &self.parts.len())
            .finish_non_exhaustive()
    }
}

/// Describe `bytes`, and refuse them unless they have exactly these two digests.
pub fn verify_docx(bytes: &[u8], source: Digest, manifest: Digest) -> Result<NativeReview> {
    if bytes.len() > MAX_BYTES {
        return Err(TooLarge);
    }
    // Nothing is unpacked from a file that is not the one that was announced.
    if sha256_bytes(bytes) != source {
        return Err(Mismatch);
    }
    let review = inspect_docx(bytes)?;
    if review.manifest != manifest {
        return Err(Mismatch);
    }
    Ok(review)
}

/// Describe a DOCX as the browser does.
pub fn inspect_docx(bytes: &[u8]) -> Result<NativeReview> {
    let package = Package::open(bytes)?;
    let main = package.check()?;
    let document = visible(package.part(&main)?)?;
    let document = serde_json::to_vec(&document).map_err(|_| Unreadable)?;

    let mut parts: Vec<String> = package.0.into_keys().collect();
    // JavaScript compares UTF-16 units, which puts emoji before some other characters.
    parts.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let source = sha256_bytes(bytes);
    let manifest = serde_json::to_vec(&Manifest {
        version: 1,
        format: "docx",
        sha256: source.to_hex(),
        size: bytes.len(),
        parts: &parts,
        visible: sha256_bytes(&document).to_hex(),
    })
    .map_err(|_| Unreadable)?;
    Ok(NativeReview {
        manifest: sha256_bytes(&manifest),
        document,
        parts,
        source,
    })
}

// The order of the fields below is the order in the JSON, so it is part of the digests.

#[derive(Serialize)]
struct Manifest<'a> {
    version: u8,
    format: &'static str,
    sha256: String,
    size: usize,
    parts: &'a [String],
    visible: String,
}

#[derive(Serialize)]
struct Document {
    app: &'static str,
    nodes: Vec<Block>,
}

#[derive(Serialize)]
struct Block {
    #[serde(rename = "ref")]
    reference: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    attrs: Option<Attrs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runs: Option<Vec<Run>>,
}

#[derive(Default, Serialize)]
struct Attrs {
    #[serde(skip_serializing_if = "Option::is_none")]
    row: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    col: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dir: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    align: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    list: Option<String>,
}

#[derive(Serialize)]
struct Run {
    text: String,
    marks: Marks,
}

#[derive(Default, PartialEq, Serialize)]
struct Marks {
    #[serde(skip_serializing_if = "Option::is_none")]
    bold: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    italic: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    underline: Option<&'static str>,
}

struct Link {
    path: String,
    kind: String,
}

struct Package(BTreeMap<String, Vec<u8>>);

impl Package {
    fn open(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(TooLarge);
        }
        if !bytes.starts_with(b"PK\x03\x04") {
            return Err(Unreadable);
        }
        // Without a comment there is one place where the index can be. With one, two readers
        // could each find an index of their own.
        let end = bytes.len().checked_sub(22).ok_or(Unreadable)?;
        if !bytes[end..].starts_with(b"PK\x05\x06") || !bytes.ends_with(&[0, 0]) {
            return Err(Ambiguous);
        }
        let parts = read_zip_archive(
            bytes,
            SandboxBudgets {
                max_archive_bytes: MAX_BYTES,
                max_entries: MAX_ENTRIES,
                max_entry_uncompressed_bytes: MAX_BYTES,
                max_uncompressed_bytes: MAX_BYTES,
                // The Worker has no limit for this. The total above bounds the work.
                max_expansion_ratio: usize::MAX,
                max_pdf_revisions: 0,
            },
        )
        .map_err(|error| match error {
            CollabError::BudgetExceeded => TooLarge,
            _ => Unreadable,
        })?;
        // JavaScript's decoder drops a byte order mark.
        if parts.keys().any(|name| name.starts_with('\u{feff}')) {
            return Err(Ambiguous);
        }
        Ok(Self(parts))
    }

    fn part(&self, name: &str) -> Result<&[u8]> {
        self.0.get(name).map(Vec::as_slice).ok_or(Unreadable)
    }

    /// Every part has a type and every internal relationship a target. Returns the name of the
    /// main part.
    fn check(&self) -> Result<String> {
        let types = parse_any(self.part(TYPES)?).map_err(|_| Unreadable)?;
        let types = types.root_element();
        if !named(types, NS_CT, "Types")? {
            return Err(Unreadable);
        }
        let mut defaults = BTreeSet::new();
        for node in all(types, NS_CT, "Default")? {
            let extension = attribute(node, "Extension")?.ok_or(Unreadable)?;
            defaults.insert(extension.to_lowercase());
        }
        let mut explicit = BTreeSet::new();
        let mut word = BTreeSet::new();
        for node in all(types, NS_CT, "Override")? {
            let name = attribute(node, "PartName")?.ok_or(Unreadable)?;
            explicit.insert(name);
            if attribute(node, "ContentType")? == Some(MAIN_TYPE) {
                word.insert(name);
            }
        }
        for name in self.0.keys() {
            let extension = name.rsplit('.').next().unwrap_or(name).to_lowercase();
            if name != TYPES
                && !name.ends_with('/')
                && !explicit.contains(format!("/{name}").as_str())
                && !defaults.contains(&extension)
            {
                return Err(Unreadable);
            }
        }
        for name in self.0.keys().filter(|name| name.ends_with(".rels")) {
            for link in self.relations(&owner(name))? {
                if !self.0.contains_key(&link.path)
                    && !self.0.contains_key(&decode_uri(&link.path)?)
                {
                    return Err(Unreadable);
                }
            }
        }
        let main = self
            .relations("")?
            .into_iter()
            .find(|link| link.kind == "officeDocument")
            .ok_or(Unreadable)?
            .path;
        if !self.0.contains_key(&main) || !word.contains(format!("/{main}").as_str()) {
            return Err(Unreadable);
        }
        Ok(main)
    }

    /// The relationships of `part` inside the package. An external target is never opened.
    fn relations(&self, part: &str) -> Result<Vec<Link>> {
        let (folder, file) = part
            .rfind('/')
            .map_or(("", part), |at| part.split_at(at + 1));
        let Some(bytes) = self.0.get(&format!("{folder}_rels/{file}.rels")) else {
            return Ok(Vec::new());
        };
        let doc = parse_any(bytes).map_err(|_| Unreadable)?;
        let root = doc.root_element();
        if !named(root, NS_REL, "Relationships")? {
            return Err(Unreadable);
        }
        let mut ids = BTreeSet::new();
        let mut links = Vec::new();
        for node in all(root, NS_REL, "Relationship")? {
            let [id, kind, target] = ["Id", "Type", "Target"].map(|name| attribute(node, name));
            let (Some(id), Some(kind), Some(target)) = (id?, kind?, target?) else {
                return Err(Unreadable);
            };
            if id.is_empty() || kind.is_empty() || target.is_empty() || ids.contains(id) {
                return Err(Unreadable);
            }
            if attribute(node, "TargetMode")? == Some("External") {
                continue;
            }
            ids.insert(id);
            let mut path: Vec<&str> = match folder.strip_suffix('/') {
                Some(folder) if !target.starts_with('/') => folder.split('/').collect(),
                _ => Vec::new(),
            };
            for step in target.split('#').next().unwrap_or_default().split('/') {
                match step {
                    ".." => {
                        path.pop().ok_or(Unreadable)?;
                    }
                    "" | "." => {}
                    step => path.push(step),
                }
            }
            links.push(Link {
                path: path.join("/"),
                kind: kind.rsplit('/').next().unwrap_or(kind).to_owned(),
            });
        }
        Ok(links)
    }
}

/// The part that a relationship part belongs to. The package itself has no name.
fn owner(rels: &str) -> String {
    let rels = rels.strip_suffix(".rels").unwrap_or(rels);
    if let Some(name) = rels.strip_prefix("_rels/") {
        return name.to_owned();
    }
    rels.replacen("/_rels/", "/", 1)
}

/// JavaScript's `decodeURI`: escapes of reserved characters stay as they are.
fn decode_uri(path: &str) -> Result<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte != b'%' {
            out.push(byte);
            at += 1;
            continue;
        }
        let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        let (Some(high), Some(low)) = (digit(at + 1), digit(at + 2)) else {
            return Err(Unreadable);
        };
        let decoded = (high * 16 + low) as u8;
        if b";/?:@&=+$,#".contains(&decoded) {
            out.extend_from_slice(&bytes[at..at + 3]);
        } else {
            out.push(decoded);
        }
        at += 3;
    }
    String::from_utf8(out).map_err(|_| Unreadable)
}

// The browser's reader knows names without their namespace. An element that only looks like
// one of these is refused, so that both readers see the same one.

fn named(node: Node<'_, '_>, namespace: &str, name: &str) -> Result<bool> {
    if !node.is_element() || node.tag_name().name() != name {
        return Ok(false);
    }
    if node.tag_name().namespace() != Some(namespace) {
        return Err(Ambiguous);
    }
    Ok(true)
}

fn all<'a, 'i>(node: Node<'a, 'i>, namespace: &str, name: &str) -> Result<Vec<Node<'a, 'i>>> {
    let mut out = Vec::new();
    for child in node.children() {
        if named(child, namespace, name)? {
            out.push(child);
        }
    }
    Ok(out)
}

/// The first child with this name.
fn one<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Result<Option<Node<'a, 'i>>> {
    for child in node.children() {
        if named(child, NS_W, name)? {
            return Ok(Some(child));
        }
    }
    Ok(None)
}

fn path<'a, 'i>(node: Option<Node<'a, 'i>>, names: &[&str]) -> Result<Option<Node<'a, 'i>>> {
    let mut at = node;
    for name in names {
        at = match at {
            Some(node) => one(node, name)?,
            None => None,
        };
    }
    Ok(at)
}

/// A parser turns a literal tab or line break in a value into a space. The browser does not.
fn value<'a>(node: Node<'a, '_>, attr: Attribute<'a, '_>) -> Result<&'a str> {
    let raw = &node.document().input_text()[attr.range_value()];
    if raw.contains(['\t', '\n', '\r']) {
        return Err(Ambiguous);
    }
    Ok(attr.value())
}

/// An attribute without a namespace.
fn attribute<'a>(node: Node<'a, '_>, name: &str) -> Result<Option<&'a str>> {
    node.attributes()
        .find(|attr| attr.namespace().is_none() && attr.name() == name)
        .map(|attr| value(node, attr))
        .transpose()
}

/// `w:val`, which the browser finds by exactly this name.
fn val<'a>(node: Option<Node<'a, '_>>) -> Result<Option<&'a str>> {
    let Some(node) = node else {
        return Ok(None);
    };
    let Some(attr) = node.attributes().find(|attr| attr.name() == "val") else {
        return Ok(None);
    };
    if attr.namespace() != Some(NS_W)
        || &node.document().input_text()[attr.range_qname()] != "w:val"
    {
        return Err(Ambiguous);
    }
    value(node, attr).map(Some)
}

/// A switch such as `<w:b/>`. It can also say that it is off.
fn on(node: Option<Node<'_, '_>>) -> Result<bool> {
    Ok(node.is_some() && !matches!(val(node)?, Some("0" | "false" | "off" | "none")))
}

fn visible(bytes: &[u8]) -> Result<Document> {
    let doc = parse_any(bytes).map_err(|_| Unreadable)?;
    let root = doc.root_element();
    if !named(root, NS_W, "document")? {
        return Err(Unreadable);
    }
    let body = one(root, "body")?.ok_or(Unreadable)?;
    let mut found = Vec::new();
    blocks(body, &mut found)?;
    let mut nodes = Vec::new();
    for (count, block) in found.into_iter().enumerate() {
        let reference = count.to_string();
        if block.tag_name().name() == "p" {
            push(&mut nodes, paragraph(block, reference)?)?;
        } else {
            table(block, reference, &mut nodes)?;
        }
    }
    // The browser starts no shared document from nothing.
    if nodes.is_empty() {
        return Err(Unreadable);
    }
    Ok(Document {
        app: "nosos",
        nodes,
    })
}

fn push(nodes: &mut Vec<Block>, block: Block) -> Result<()> {
    if nodes.len() == MAX_NODES {
        return Err(TooLarge);
    }
    nodes.push(block);
    Ok(())
}

/// The paragraphs and tables of a container, also those inside content controls.
fn blocks<'a, 'i>(node: Node<'a, 'i>, out: &mut Vec<Node<'a, 'i>>) -> Result<()> {
    for kid in node.children().filter(Node::is_element) {
        let name = kid.tag_name().name();
        match name {
            "p" | "tbl" if named(kid, NS_W, name)? => out.push(kid),
            "sdt" | "sdtContent" | "ins" | "customXml" if named(kid, NS_W, name)? => {
                blocks(kid, out)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn paragraph(block: Node<'_, '_>, reference: String) -> Result<Block> {
    let look = one(block, "pPr")?;
    let align = match val(path(look, &["jc"])?)? {
        Some("center") => Some("center"),
        Some("right" | "end") => Some("end"),
        Some("both" | "distribute") => Some("justify"),
        _ => None,
    };
    let numbering = path(look, &["numPr"])?;
    let list = if numbering.is_some() && val(path(numbering, &["numId"])?)? != Some("0") {
        let level = val(path(numbering, &["ilvl"])?)?;
        let level = level.filter(|l| l.len() == 1 && l.as_bytes()[0].is_ascii_digit());
        Some(level.unwrap_or("0").to_owned())
    } else {
        None
    };
    let attrs = Attrs {
        dir: on(path(look, &["bidi"])?)?.then_some("rtl"),
        align,
        style: val(path(look, &["pStyle"])?)?
            .filter(|style| !style.is_empty())
            .map(str::to_owned),
        list,
        ..Attrs::default()
    };
    let mut parts = Vec::new();
    runs(block, &mut parts)?;
    Ok(formatted(reference, None, "paragraph", attrs, parts))
}

fn table(block: Node<'_, '_>, reference: String, nodes: &mut Vec<Block>) -> Result<()> {
    push(
        nodes,
        Block {
            reference: reference.clone(),
            parent: None,
            kind: "table",
            attrs: None,
            text: None,
            runs: None,
        },
    )?;
    for (row, tr) in all(block, NS_W, "tr")?.into_iter().enumerate() {
        let mut cells = Vec::new();
        for kid in tr.children() {
            if named(kid, NS_W, "tc")? {
                cells.push(kid);
            } else if named(kid, NS_W, "sdt")? {
                if let Some(content) = one(kid, "sdtContent")? {
                    cells.extend(all(content, NS_W, "tc")?);
                }
            }
        }
        let mut col = 0u64;
        for tc in cells {
            let mut inside = Vec::new();
            blocks(tc, &mut inside)?;
            let first = path(inside.first().copied(), &["pPr", "bidi"])?;
            let attrs = Attrs {
                row: Some(row.to_string()),
                col: Some(col.to_string()),
                dir: on(first)?.then_some("rtl"),
                ..Attrs::default()
            };
            push(
                nodes,
                formatted(
                    format!("{reference}.{row}.{col}"),
                    Some(reference.clone()),
                    "cell",
                    attrs,
                    cell(tc)?,
                ),
            )?;
            col += span(tc)?;
        }
    }
    Ok(())
}

/// The columns that a cell covers.
fn span(tc: Node<'_, '_>) -> Result<u64> {
    let Some(text) = val(path(Some(tc), &["tcPr", "gridSpan"])?)? else {
        return Ok(1);
    };
    // JavaScript also reads "1.5", "0x2" and " 2 " as numbers.
    if text.is_empty() || text.len() > 9 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Ambiguous);
    }
    Ok(text.parse::<u64>().map_err(|_| Ambiguous)?.max(1))
}

/// The runs of a cell. Runs of different paragraphs stay apart, even if they look the same.
fn cell(tc: Node<'_, '_>) -> Result<Vec<Run>> {
    let plain = |text| Run {
        text,
        marks: Marks::default(),
    };
    let mut inside = Vec::new();
    blocks(tc, &mut inside)?;
    let mut out = Vec::new();
    for (i, part) in inside.into_iter().enumerate() {
        if i > 0 {
            out.push(plain("\n".to_owned()));
        }
        if part.tag_name().name() == "p" {
            let mut own = Vec::new();
            runs(part, &mut own)?;
            out.append(&mut own);
            continue;
        }
        let mut rows = Vec::new();
        for tr in all(part, NS_W, "tr")? {
            let mut columns = Vec::new();
            for tc in all(tr, NS_W, "tc")? {
                columns.push(
                    cell(tc)?
                        .into_iter()
                        .map(|run| run.text)
                        .collect::<String>(),
                );
            }
            rows.push(columns.join("\t"));
        }
        out.push(plain(rows.join("\n")));
    }
    Ok(out)
}

/// The words that are on the page. What was deleted or moved away is not.
fn runs(node: Node<'_, '_>, out: &mut Vec<Run>) -> Result<()> {
    for kid in node.children().filter(Node::is_element) {
        let name = kid.tag_name().name();
        match name {
            "r" if named(kid, NS_W, name)? => {}
            "ins" | "moveTo" | "hyperlink" | "smartTag" | "sdt" | "sdtContent" | "fldSimple"
                if named(kid, NS_W, name)? =>
            {
                runs(kid, out)?;
                continue;
            }
            _ => continue,
        }
        let look = one(kid, "rPr")?;
        let mark = |name: &str| -> Result<Option<&'static str>> {
            Ok(on(path(look, &[name])?)?.then_some("true"))
        };
        let marks = Marks {
            bold: mark("b")?,
            italic: mark("i")?,
            underline: mark("u")?,
        };
        let mut text = String::new();
        for part in kid.children().filter(Node::is_element) {
            let name = part.tag_name().name();
            match name {
                "t" if named(part, NS_W, name)? => words(part, &mut text)?,
                "tab" if named(part, NS_W, name)? => text.push('\t'),
                "br" | "cr" if named(part, NS_W, name)? => text.push('\n'),
                "noBreakHyphen" if named(part, NS_W, name)? => text.push('\u{2011}'),
                _ => {}
            }
        }
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.marks == marks => last.text.push_str(&text),
            _ => out.push(Run { text, marks }),
        }
    }
    Ok(())
}

fn words(node: Node<'_, '_>, out: &mut String) -> Result<()> {
    // A parser turns a literal carriage return into a line feed. The browser does not.
    if node.document().input_text()[node.range()].contains('\r') {
        return Err(Ambiguous);
    }
    for text in node.descendants().filter(Node::is_text) {
        out.push_str(text.text().unwrap_or_default());
    }
    Ok(())
}

fn formatted(
    reference: String,
    parent: Option<String>,
    kind: &'static str,
    attrs: Attrs,
    parts: Vec<Run>,
) -> Block {
    Block {
        reference,
        parent,
        kind,
        attrs: Some(attrs),
        text: Some(parts.iter().map(|run| run.text.as_str()).collect()),
        runs: parts
            .iter()
            .any(|run| run.marks != Marks::default())
            .then_some(parts),
    }
}
