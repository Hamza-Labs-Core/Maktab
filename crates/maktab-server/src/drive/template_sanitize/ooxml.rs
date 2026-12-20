//! Word, Excel and PowerPoint packages, rebuilt part by part.
//!
//! The cleaner starts at the main part and follows relationships. A part is copied only
//! when kept markup refers to it, is read by a real XML parser, and is written again from
//! the vocabulary in [`super::vocab`]. Part names, relationship IDs, content types and the
//! package root are generated, so nothing of the author's package layout survives.
//!
//! Hidden content is found by what Office would show, not by how it is spelled: text
//! hidden by a style, every spelling of a boolean, hidden and zero-sized rows and columns,
//! number formats that show nothing, and shapes or slides switched off.

use super::vocab::{self, Act};
use super::xml::{
    self, child, flag, is, ns, on_off, El, Item, NS_A, NS_CT, NS_MC, NS_MS_OFFICE, NS_P, NS_PIC,
    NS_R, NS_REL, NS_W, NS_WP, NS_X, NS_XML,
};
use super::zip::{parse_zip_strict, write_zip_stored, ZipEntry};
use super::{image, invalid};
use crate::drive::DriveError;
use maktab_protocol::drive::ItemKind;
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const URI_TABLE: &str = "http://schemas.openxmlformats.org/drawingml/2006/table";
const CT_PACKAGE: &str = "application/vnd.openxmlformats-package.";
const CT_OFFICE: &str = "application/vnd.openxmlformats-officedocument.";

/// Relationships that are understood and left out: people, comments, links, code, data
/// sources, notes and settings. A kind named neither here nor in [`Part::of_rel`] is
/// refused.
const DROPPED_RELS: &str = "comments header footer footnotes endnotes settings webSettings \
    customXml customXmlProps glossaryDocument hyperlink oleObject package chart chartsheet \
    dialogsheet diagramData diagramLayout diagramQuickStyle diagramColors notesSlide \
    notesMaster handoutMaster presProps viewProps tableStyles printerSettings calcChain \
    externalLink externalLinkPath connections queryTable drawing vmlDrawing table \
    tableSingleCells pivotTable pivotCacheDefinition pivotCacheRecords tags commentAuthors \
    revisionHeaders revisionLog usernames sheetMetadata volatileDependencies xmlMaps ctrlProp \
    control video audio font slideUpdateInfo stylesWithEffects customProperty";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part {
    Document,
    WordStyles,
    Numbering,
    Fonts,
    Theme,
    Workbook,
    Sheet,
    SheetStyles,
    Strings,
    Presentation,
    Slide,
    Layout,
    Master,
    Image,
}

struct Spec {
    /// Last segment of the relationship type that leads to the part.
    rel: &'static str,
    stem: &'static str,
    content_type: &'static str,
    root: (&'static str, &'static str),
}

const fn spec(
    rel: &'static str,
    stem: &'static str,
    content_type: &'static str,
    root: (&'static str, &'static str),
) -> Spec {
    Spec {
        rel,
        stem,
        content_type,
        root,
    }
}

impl Part {
    /// The part a relationship of `source` leads to, by the last segment of its type.
    fn of_rel(source: Part, name: &str) -> Option<Part> {
        Some(match (source, name) {
            (Part::Document, "styles") => Part::WordStyles,
            (Part::Document, "numbering") => Part::Numbering,
            (Part::Document, "fontTable") => Part::Fonts,
            (Part::Workbook, "styles") => Part::SheetStyles,
            (Part::Workbook, "worksheet") => Part::Sheet,
            (Part::Workbook, "sharedStrings") => Part::Strings,
            (Part::Presentation, "slide") => Part::Slide,
            (Part::Presentation | Part::Layout, "slideMaster") => Part::Master,
            (Part::Slide | Part::Master, "slideLayout") => Part::Layout,
            (_, "theme") => Part::Theme,
            (_, "image") => Part::Image,
            _ => return None,
        })
    }

    /// Parts used by being related to `self`, without a reference in its markup.
    fn implied(self) -> &'static [Part] {
        match self {
            Part::Document => &[Part::WordStyles, Part::Numbering, Part::Fonts, Part::Theme],
            Part::Workbook => &[Part::SheetStyles, Part::Theme],
            Part::Presentation | Part::Master => &[Part::Theme],
            Part::Slide => &[Part::Layout],
            Part::Layout => &[Part::Master],
            _ => &[],
        }
    }

    fn spec(self) -> Spec {
        match self {
            Part::Document => spec(
                "officeDocument",
                "word/document",
                "wordprocessingml.document.main+xml",
                (NS_W, "document"),
            ),
            Part::WordStyles => spec(
                "styles",
                "word/styles",
                "wordprocessingml.styles+xml",
                (NS_W, "styles"),
            ),
            Part::Numbering => spec(
                "numbering",
                "word/numbering",
                "wordprocessingml.numbering+xml",
                (NS_W, "numbering"),
            ),
            Part::Fonts => spec(
                "fontTable",
                "word/fontTable",
                "wordprocessingml.fontTable+xml",
                (NS_W, "fonts"),
            ),
            Part::Theme => spec("theme", "theme/theme", "theme+xml", (NS_A, "theme")),
            Part::Workbook => spec(
                "officeDocument",
                "xl/workbook",
                "spreadsheetml.sheet.main+xml",
                (NS_X, "workbook"),
            ),
            Part::Sheet => spec(
                "worksheet",
                "xl/worksheets/sheet",
                "spreadsheetml.worksheet+xml",
                (NS_X, "worksheet"),
            ),
            Part::SheetStyles => spec(
                "styles",
                "xl/styles",
                "spreadsheetml.styles+xml",
                (NS_X, "styleSheet"),
            ),
            Part::Strings => spec(
                "sharedStrings",
                "xl/sharedStrings",
                "spreadsheetml.sharedStrings+xml",
                (NS_X, "sst"),
            ),
            Part::Presentation => spec(
                "officeDocument",
                "ppt/presentation",
                "presentationml.presentation.main+xml",
                (NS_P, "presentation"),
            ),
            Part::Slide => spec(
                "slide",
                "ppt/slides/slide",
                "presentationml.slide+xml",
                (NS_P, "sld"),
            ),
            Part::Layout => spec(
                "slideLayout",
                "ppt/slideLayouts/slideLayout",
                "presentationml.slideLayout+xml",
                (NS_P, "sldLayout"),
            ),
            Part::Master => spec(
                "slideMaster",
                "ppt/slideMasters/slideMaster",
                "presentationml.slideMaster+xml",
                (NS_P, "sldMaster"),
            ),
            Part::Image => spec("image", "media/image", "", ("", "")),
        }
    }

    fn is_numbered(self) -> bool {
        matches!(
            self,
            Part::Theme | Part::Sheet | Part::Slide | Part::Layout | Part::Master | Part::Image
        )
    }
}

/// Clean a package of `kind`.
pub(super) fn clean(kind: ItemKind, raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let (main, folder, source) = match kind {
        ItemKind::Nosos => (Part::Document, "word", "word/document.xml"),
        ItemKind::Jadawel => (Part::Workbook, "xl", "xl/workbook.xml"),
        ItemKind::Shara2e7 => (Part::Presentation, "ppt", "ppt/presentation.xml"),
        _ => return Err(invalid()),
    };
    let mut parts = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for entry in parse_zip_strict(raw)? {
        let name = entry.name;
        if name.starts_with('/')
            || name.contains('\\')
            || name.split('/').any(|segment| matches!(segment, "." | ".."))
            || !seen.insert(name.to_ascii_lowercase())
        {
            return Err(invalid());
        }
        parts.insert(name, entry.data);
    }
    let mut cleaner = Cleaner {
        folder,
        parts: Rc::new(parts),
        done: BTreeMap::new(),
        out: Vec::new(),
        types: Vec::new(),
        numbers: BTreeMap::new(),
        word: WordStyles::default(),
        book: Book::default(),
    };
    let main = cleaner.part(source, main)?;
    Ok(cleaner.finish(&main))
}

struct Rel {
    /// `None` for a relationship that is left out, and for any external one.
    part: Option<Part>,
    target: String,
}

/// The relationships of the part being cleaned: what the source declared, and what the
/// rebuilt part uses.
struct Links {
    part: Part,
    declared: BTreeMap<String, Rel>,
    used: BTreeMap<String, String>,
    out: Vec<(Part, String)>,
}

impl Links {
    fn first(&self, part: Part) -> Option<String> {
        self.declared
            .values()
            .find(|rel| rel.part == Some(part))
            .map(|rel| rel.target.clone())
    }
}

/// Text hidden by a style further out than the run.
#[derive(Clone, Copy, Default)]
struct Inherited {
    paragraph: bool,
    table: bool,
}

struct Cleaner {
    folder: &'static str,
    parts: Rc<BTreeMap<String, Vec<u8>>>,
    /// Source part to generated name.
    done: BTreeMap<String, String>,
    out: Vec<ZipEntry>,
    types: Vec<(String, String)>,
    numbers: BTreeMap<&'static str, usize>,
    word: WordStyles,
    book: Book,
}

impl Cleaner {
    /// Clean one part and everything it uses. Returns its generated name.
    fn part(&mut self, source: &str, part: Part) -> Result<String, DriveError> {
        if let Some(name) = self.done.get(source) {
            return Ok(name.clone());
        }
        let parts = Rc::clone(&self.parts);
        let bytes = parts.get(source).ok_or_else(invalid)?;
        let spec = part.spec();
        if part == Part::Image {
            let (extension, media_type, data) = image::clean(bytes)?;
            let name = self.name(part, spec.stem, extension);
            self.done.insert(source.to_owned(), name.clone());
            self.emit(name.clone(), media_type.to_owned(), data);
            return Ok(name);
        }
        // Named before it is cleaned: a layout and its master refer to each other.
        let name = self.name(part, spec.stem, "xml");
        self.done.insert(source.to_owned(), name.clone());

        let doc = xml::parse(bytes)?;
        let root = doc.root_element();
        if !is(root, spec.root.0, spec.root.1) {
            return Err(invalid());
        }
        let mut links = self.links(source, part)?;
        let tree = match part {
            Part::Workbook => self.workbook(&mut links, root)?,
            Part::Sheet => self.worksheet(&mut links, root)?,
            _ => {
                if part == Part::Document {
                    if let Some(target) = links.first(Part::WordStyles) {
                        let styles = xml::parse(parts.get(&target).ok_or_else(invalid)?)?;
                        self.word = WordStyles::read(styles.root_element())?;
                    }
                }
                self.single(&mut links, root)?
            }
        };
        for wanted in part.implied() {
            if let Some(target) = links.first(*wanted) {
                let name = self.part(&target, *wanted)?;
                links.out.push((*wanted, name));
            }
        }
        if !links.out.is_empty() {
            let (dir, file) = name.rsplit_once('/').ok_or_else(invalid)?;
            self.out.push(ZipEntry {
                name: format!("{dir}/_rels/{file}.rels"),
                data: relationships(&name, &links.out),
            });
        }
        self.emit(
            name.clone(),
            format!("{CT_OFFICE}{}", spec.content_type),
            tree.to_part(),
        );
        Ok(name)
    }

    /// Rebuild an element that must survive as exactly one element.
    fn single(&mut self, links: &mut Links, node: Node<'_, '_>) -> Result<El, DriveError> {
        let mut rebuilt = Vec::new();
        self.node(links, node, Inherited::default(), &mut rebuilt)?;
        match (rebuilt.pop(), rebuilt.is_empty()) {
            (Some(Item::El(el)), true) => Ok(el),
            _ => Err(invalid()),
        }
    }

    fn name(&mut self, part: Part, stem: &'static str, extension: &str) -> String {
        if !part.is_numbered() {
            return format!("{stem}.{extension}");
        }
        let number = self.numbers.entry(stem).or_insert(0);
        *number += 1;
        match part {
            Part::Theme | Part::Image => {
                format!("{}/{stem}{number}.{extension}", self.folder)
            }
            _ => format!("{stem}{number}.{extension}"),
        }
    }

    fn emit(&mut self, name: String, content_type: String, data: Vec<u8>) {
        self.types.push((name.clone(), content_type));
        self.out.push(ZipEntry { name, data });
    }

    fn links(&self, source: &str, part: Part) -> Result<Links, DriveError> {
        let (dir, file) = source.rsplit_once('/').ok_or_else(invalid)?;
        let mut declared = BTreeMap::new();
        if let Some(bytes) = self.parts.get(&format!("{dir}/_rels/{file}.rels")) {
            let doc = xml::parse(bytes)?;
            if !is(doc.root_element(), NS_REL, "Relationships") {
                return Err(invalid());
            }
            for rel in doc.root_element().children().filter(Node::is_element) {
                if !is(rel, NS_REL, "Relationship") {
                    return Err(invalid());
                }
                let id = rel.attribute("Id").ok_or_else(invalid)?;
                let kind = rel.attribute("Type").ok_or_else(invalid)?;
                let target = rel.attribute("Target").ok_or_else(invalid)?;
                let external = match rel.attribute("TargetMode") {
                    None | Some("Internal") => false,
                    Some("External") => true,
                    Some(_) => return Err(invalid()),
                };
                let name = kind.strip_prefix(NS_R).and_then(|k| k.strip_prefix('/'));
                let known = name.and_then(|name| Part::of_rel(part, name));
                let left_out = kind.starts_with(NS_MS_OFFICE)
                    || kind.starts_with(NS_REL)
                    || name.is_some_and(|name| {
                        DROPPED_RELS.split_ascii_whitespace().any(|d| d == name)
                    });
                if known.is_none() && !left_out {
                    return Err(invalid());
                }
                let rel = Rel {
                    part: known.filter(|_| !external),
                    target: resolve(dir, target),
                };
                if declared.insert(id.to_owned(), rel).is_some() {
                    return Err(invalid());
                }
            }
        }
        Ok(Links {
            part,
            declared,
            used: BTreeMap::new(),
            out: Vec::new(),
        })
    }

    /// The generated relationship ID for the part that `id` refers to.
    fn relate(&mut self, links: &mut Links, id: &str, want: Part) -> Result<String, DriveError> {
        if let Some(new) = links.used.get(id) {
            return Ok(new.clone());
        }
        let rel = links.declared.get(id).ok_or_else(invalid)?;
        if rel.part != Some(want) {
            return Err(invalid());
        }
        let name = self.part(&rel.target, want)?;
        links.out.push((want, name));
        let new = format!("rId{}", links.out.len());
        links.used.insert(id.to_owned(), new.clone());
        Ok(new)
    }

    /// Rebuild `node` into `out`.
    fn node(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        mut inherited: Inherited,
        out: &mut Vec<Item>,
    ) -> Result<(), DriveError> {
        let namespace = ns(node);
        let name = node.tag_name().name();
        if namespace == NS_MC {
            // The fallback is the plain form of an extension. Without one, an application
            // that does not know the extension shows nothing.
            if name != "AlternateContent" {
                return Err(invalid());
            }
            if let Some(fallback) = child(node, NS_MC, "Fallback") {
                self.children(links, fallback, inherited, out)?;
            }
            return Ok(());
        }
        if namespace.starts_with(NS_MS_OFFICE) {
            return Ok(());
        }
        let vocab = vocab::of(namespace).ok_or_else(invalid)?;

        if namespace == NS_W {
            match name {
                "r" if self.word.run_is_hidden(node, inherited)? => return Ok(()),
                "p" => inherited.paragraph = self.word.paragraph_is_hidden(node),
                "tbl" => inherited.table = self.word.table_is_hidden(node),
                "tr" if row_is_hidden(node)? => return Ok(()),
                "tc" => {
                    let properties = child(node, NS_W, "tcPr");
                    if properties.is_some_and(|p| child(p, NS_W, "cellDel").is_some()) {
                        // A cell deleted under tracking: keep the grid, not the text.
                        let mut cell = El::new(NS_W, "tc");
                        if let Some(properties) = properties {
                            self.node(links, properties, inherited, &mut cell.children)?;
                        }
                        cell.push(El::new(NS_W, "p"));
                        out.push(Item::El(cell));
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        if object_is_hidden(node)? {
            return Ok(());
        }
        if is(node, NS_A, "graphicData") {
            let uri = node.attribute("uri").unwrap_or_default();
            if uri != NS_PIC && uri != URI_TABLE {
                return Err(invalid());
            }
        }
        if is(node, NS_P, "sldId") && self.slide_is_hidden(links, node)? {
            return Ok(());
        }
        match vocab.element(name) {
            Act::Keep => {}
            Act::Drop => return Ok(()),
            Act::Unwrap => return self.children(links, node, inherited, out),
            Act::Refuse => return Err(invalid()),
        }
        let mut el = El::new(vocab.ns, name);
        self.attributes(links, node, &mut el)?;
        if vocab.holds_text(name) {
            set_text(&mut el, node)?;
        } else {
            self.children(links, node, inherited, &mut el.children)?;
        }
        let shows_something = el
            .children
            .iter()
            .any(|c| matches!(c, Item::El(c) if c.name != "rPr"));
        if namespace == NS_W && !shows_something && matches!(name, "r" | "drawing") {
            // Everything the run showed was removed.
            return Ok(());
        }
        out.push(Item::El(el));
        Ok(())
    }

    fn children(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        inherited: Inherited,
        out: &mut Vec<Item>,
    ) -> Result<(), DriveError> {
        for item in node.children() {
            if item.is_element() {
                self.node(links, item, inherited, out)?;
            } else if item.is_text() && !item.text().unwrap_or_default().trim().is_empty() {
                // Text outside the elements that show it.
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn attributes(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        el: &mut El,
    ) -> Result<(), DriveError> {
        let namespace = ns(node);
        let name = node.tag_name().name();
        let vocab = vocab::of(namespace).ok_or_else(invalid)?;
        // Word qualifies its attributes; the other vocabularies do not.
        let own = if namespace == NS_W { NS_W } else { "" };
        for attribute in node.attributes() {
            let key = attribute.name();
            let value = attribute.value();
            let attribute_ns = attribute.namespace().unwrap_or("");
            if attribute_ns == NS_R {
                let want = match (key, name) {
                    // A linked picture, and the settings of one printer.
                    ("link", _) | ("id", "pageSetup") => continue,
                    ("embed", "blip") if value.is_empty() => continue,
                    ("embed", "blip") => Part::Image,
                    ("id", "sldId") => Part::Slide,
                    ("id", "sldMasterId") => Part::Master,
                    ("id", "sldLayoutId") => Part::Layout,
                    _ => return Err(invalid()),
                };
                let id = self.relate(links, value, want)?;
                el.attrs.push((NS_R, key.to_owned(), id));
                continue;
            }
            if attribute_ns == NS_MC
                || attribute_ns == NS_XML
                || attribute_ns.starts_with(NS_MS_OFFICE)
            {
                continue;
            }
            if attribute_ns != own {
                return Err(invalid());
            }
            match vocab.attribute(key) {
                Act::Keep => {}
                Act::Drop => continue,
                _ => return Err(invalid()),
            }
            let value = match (key, name) {
                // Shown nowhere in the document, and often a file name or a person.
                ("name", "cNvPr" | "docPr") => {
                    let id: u32 = node
                        .attribute("id")
                        .and_then(|id| id.parse().ok())
                        .unwrap_or_default();
                    format!("Object {id}")
                }
                ("name", "theme" | "clrScheme" | "fontScheme" | "fmtScheme") => {
                    String::from("Template")
                }
                ("name", "cSld") if links.part == Part::Slide => continue,
                _ => value.to_owned(),
            };
            el.attrs.push((own, key.to_owned(), value));
        }
        Ok(())
    }

    fn slide_is_hidden(&self, links: &Links, node: Node<'_, '_>) -> Result<bool, DriveError> {
        let id = node.attribute((NS_R, "id")).ok_or_else(invalid)?;
        let rel = links.declared.get(id).ok_or_else(invalid)?;
        let doc = xml::parse(self.parts.get(&rel.target).ok_or_else(invalid)?)?;
        Ok(flag(doc.root_element(), "show")? == Some(false))
    }

    fn finish(mut self, main: &str) -> Vec<u8> {
        let mut types = El::new(NS_CT, "Types");
        for (extension, content_type) in [
            ("rels", format!("{CT_PACKAGE}relationships+xml")),
            ("xml", String::from("application/xml")),
        ] {
            types.push(
                El::new(NS_CT, "Default")
                    .attr("Extension", extension)
                    .attr("ContentType", content_type),
            );
        }
        for (name, content_type) in &self.types {
            types.push(
                El::new(NS_CT, "Override")
                    .attr("PartName", format!("/{name}"))
                    .attr("ContentType", content_type.as_str()),
            );
        }
        let mut root = El::new(NS_REL, "Relationships");
        root.push(
            El::new(NS_REL, "Relationship")
                .attr("Id", "rId1")
                .attr("Type", format!("{NS_R}/officeDocument"))
                .attr("Target", main),
        );
        self.out.push(ZipEntry {
            name: String::from("[Content_Types].xml"),
            data: types.to_part(),
        });
        self.out.push(ZipEntry {
            name: String::from("_rels/.rels"),
            data: root.to_part(),
        });
        self.out.sort_by(|a, b| a.name.cmp(&b.name));
        write_zip_stored(&self.out)
    }
}

fn relationships(source: &str, targets: &[(Part, String)]) -> Vec<u8> {
    let up = "../".repeat(source.matches('/').count());
    let mut root = El::new(NS_REL, "Relationships");
    for (at, (part, target)) in targets.iter().enumerate() {
        root.push(
            El::new(NS_REL, "Relationship")
                .attr("Id", format!("rId{}", at + 1))
                .attr("Type", format!("{NS_R}/{}", part.spec().rel))
                .attr("Target", format!("{up}{target}")),
        );
    }
    root.to_part()
}

fn resolve(dir: &str, target: &str) -> String {
    let full = match target.strip_prefix('/') {
        Some(absolute) => absolute.to_owned(),
        None => format!("{dir}/{target}"),
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in full.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

fn set_text(el: &mut El, node: Node<'_, '_>) -> Result<(), DriveError> {
    let mut text = String::new();
    for item in node.children() {
        if item.is_element() {
            return Err(invalid());
        }
        if item.is_text() {
            text.push_str(item.text().unwrap_or_default());
        }
    }
    if matches!(el.ns, NS_W | NS_X) && el.name == "t" && text.trim() != text {
        el.attrs
            .push((NS_XML, String::from("space"), String::from("preserve")));
    }
    el.children.push(Item::Text(text));
    Ok(())
}

/// A drawing, picture, shape, group, connector or table switched off in the selection
/// pane: the flag sits on its non-visual properties.
fn object_is_hidden(node: Node<'_, '_>) -> Result<bool, DriveError> {
    let properties = match (ns(node), node.tag_name().name()) {
        (NS_WP, "inline" | "anchor") => child(node, NS_WP, "docPr"),
        (NS_P, "sp" | "grpSp" | "pic" | "cxnSp" | "graphicFrame") | (NS_PIC, "pic") => node
            .children()
            .filter(Node::is_element)
            .find(|c| c.tag_name().name().starts_with("nv"))
            .and_then(|nv| child(nv, ns(node), "cNvPr")),
        _ => None,
    };
    match properties {
        Some(properties) => Ok(flag(properties, "hidden")? == Some(true)),
        None => Ok(false),
    }
}

// ---------------------------------------------------------------------------
// Word
// ---------------------------------------------------------------------------

/// The three ways Word hides text.
const HIDING: [&str; 3] = ["vanish", "webHidden", "specVanish"];
type Hides = [Option<bool>; 3];

#[derive(Default)]
struct WordStyle {
    based_on: Option<String>,
    hides: Hides,
}

/// Which styles hide the text they apply to.
#[derive(Default)]
struct WordStyles {
    styles: BTreeMap<String, WordStyle>,
    defaults: BTreeMap<String, String>,
    everything: bool,
}

/// What a run property list says itself about hiding.
fn hides(properties: Option<Node<'_, '_>>) -> Result<Hides, DriveError> {
    let mut out = Hides::default();
    if let Some(properties) = properties {
        for (slot, name) in out.iter_mut().zip(HIDING) {
            if let Some(toggle) = child(properties, NS_W, name) {
                *slot = Some(word_toggle(toggle)?);
            }
        }
    }
    Ok(out)
}

/// A Word toggle is on when it is present without a value.
fn word_toggle(toggle: Node<'_, '_>) -> Result<bool, DriveError> {
    toggle.attribute((NS_W, "val")).map_or(Ok(true), on_off)
}

fn value_of<'a>(properties: Option<Node<'a, '_>>, name: &str) -> Option<&'a str> {
    properties
        .and_then(|p| child(p, NS_W, name))
        .and_then(|e| e.attribute((NS_W, "val")))
}

impl WordStyles {
    fn read(root: Node<'_, '_>) -> Result<Self, DriveError> {
        let mut out = Self::default();
        let defaults = child(root, NS_W, "docDefaults").and_then(|d| child(d, NS_W, "rPrDefault"));
        if let Some(defaults) = defaults {
            out.everything = hides(child(defaults, NS_W, "rPr"))?.contains(&Some(true));
        }
        for style in root.children().filter(|c| is(*c, NS_W, "style")) {
            let Some(id) = style.attribute((NS_W, "styleId")) else {
                continue;
            };
            let mut entry = WordStyle {
                based_on: value_of(Some(style), "basedOn").map(str::to_owned),
                hides: hides(child(style, NS_W, "rPr"))?,
            };
            // A table style may hide only its header row or one column. Treat that as the
            // whole table: losing a few words beats publishing hidden ones.
            for part in style.children().filter(|c| is(*c, NS_W, "tblStylePr")) {
                let part = hides(child(part, NS_W, "rPr"))?;
                for (slot, hide) in entry.hides.iter_mut().zip(part) {
                    if hide == Some(true) {
                        *slot = hide;
                    }
                }
            }
            if style
                .attribute((NS_W, "default"))
                .map_or(Ok(false), on_off)?
            {
                let kind = style.attribute((NS_W, "type")).unwrap_or("paragraph");
                out.defaults.insert(kind.to_owned(), id.to_owned());
            }
            out.styles.insert(id.to_owned(), entry);
        }
        Ok(out)
    }

    /// Whether `style`, or the default style of `kind`, hides text. The nearest style
    /// that says anything wins along `basedOn`.
    fn style_hides(&self, style: Option<&str>, kind: &str) -> bool {
        let mut found = Hides::default();
        let mut at = style.or(self.defaults.get(kind).map(String::as_str));
        for _ in 0..=self.styles.len() {
            let Some(entry) = at.and_then(|id| self.styles.get(id)) else {
                break;
            };
            for (slot, hide) in found.iter_mut().zip(entry.hides) {
                *slot = slot.or(hide);
            }
            at = entry.based_on.as_deref();
        }
        found.contains(&Some(true))
    }

    fn paragraph_is_hidden(&self, paragraph: Node<'_, '_>) -> bool {
        let style = value_of(child(paragraph, NS_W, "pPr"), "pStyle");
        self.style_hides(style, "paragraph")
    }

    fn table_is_hidden(&self, table: Node<'_, '_>) -> bool {
        let style = value_of(child(table, NS_W, "tblPr"), "tblStyle");
        self.style_hides(style, "table")
    }

    fn run_is_hidden(&self, run: Node<'_, '_>, inherited: Inherited) -> Result<bool, DriveError> {
        let properties = child(run, NS_W, "rPr");
        let direct = hides(properties)?;
        if direct.contains(&Some(true)) {
            return Ok(true);
        }
        if direct[0] == Some(false) {
            return Ok(false);
        }
        Ok(self.everything
            || inherited.paragraph
            || inherited.table
            || self.style_hides(value_of(properties, "rStyle"), "character"))
    }
}

/// A hidden table row, or one deleted under tracking.
fn row_is_hidden(row: Node<'_, '_>) -> Result<bool, DriveError> {
    let Some(properties) = child(row, NS_W, "trPr") else {
        return Ok(false);
    };
    if child(properties, NS_W, "del").is_some() {
        return Ok(true);
    }
    child(properties, NS_W, "hidden").map_or(Ok(false), word_toggle)
}

// ---------------------------------------------------------------------------
// Excel
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Book {
    /// The source text table, cleaned, and the new place of each text still in use.
    strings: Vec<El>,
    kept_strings: BTreeMap<usize, usize>,
    string_order: Vec<usize>,
    /// Cell formats that show nothing, and those that hide their formula.
    blank_formats: BTreeSet<usize>,
    hidden_formulas: BTreeSet<usize>,
    /// Lowercased names of removed sheets and defined names.
    removed: Vec<String>,
}

/// Whether a formula names something that was removed, another workbook, a link or a data
/// exchange channel. The stored result of such a formula is kept without it.
pub(super) fn formula_is_unsafe(removed: &[String], formula: &str) -> bool {
    if formula.contains(['[', '|']) || formula.contains("://") || formula.contains("#REF!") {
        return true;
    }
    let lower = formula.to_lowercase();
    removed.iter().any(|name| {
        mentions(&lower, name)
            || (name.contains('\'') && mentions(&lower, &name.replace('\'', "''")))
    })
}

fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    text.match_indices(name).any(|(at, found)| {
        !text[..at].chars().next_back().is_some_and(word)
            && !text[at + found.len()..].chars().next().is_some_and(word)
    })
}

/// A number format whose every section is empty, such as `;;;`.
fn shows_nothing(code: &str) -> bool {
    code.contains(';') && code.chars().all(|c| matches!(c, ';' | '"' | ' '))
}

fn number(node: Node<'_, '_>, name: &str) -> Result<Option<usize>, DriveError> {
    node.attribute(name)
        .map(|v| v.parse().map_err(|_| invalid()))
        .transpose()
}

/// A width or height of zero hides a column or row as well as the flag does.
fn is_zero(node: Node<'_, '_>, name: &str) -> Result<bool, DriveError> {
    match node.attribute(name) {
        None => Ok(false),
        Some(value) => Ok(value.parse::<f64>().map_err(|_| invalid())? <= 0.0),
    }
}

/// Column and row (from 1) of a reference such as `B12`.
pub(super) fn cell_position(reference: &str) -> Option<(usize, usize)> {
    let reference = reference.trim().replace('$', "");
    let letters = reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .count();
    let (column, row) = reference.split_at(letters);
    if column.is_empty() || column.len() > 3 {
        return None;
    }
    let column = column.bytes().fold(0, |n, b| {
        n * 26 + usize::from(b.to_ascii_uppercase() - b'A') + 1
    });
    let row = row.parse().ok().filter(|row| *row > 0)?;
    Some((column, row))
}

fn column_is_hidden(column: Node<'_, '_>) -> Result<bool, DriveError> {
    Ok(flag(column, "hidden")? == Some(true) || is_zero(column, "width")?)
}

/// Whether a formatting or validation rule leads to anything that was removed.
fn rule_is_unsafe(removed: &[String], rule: &El) -> bool {
    rule.attrs
        .iter()
        .any(|(_, key, value)| key == "val" && formula_is_unsafe(removed, value))
        || rule.children.iter().any(|part| match part {
            Item::Text(text) => formula_is_unsafe(removed, text),
            Item::El(part) => rule_is_unsafe(removed, part),
        })
}

impl Cleaner {
    fn workbook(&mut self, links: &mut Links, root: Node<'_, '_>) -> Result<El, DriveError> {
        let parts = Rc::clone(&self.parts);
        if let Some(target) = links.first(Part::SheetStyles) {
            let styles = xml::parse(parts.get(&target).ok_or_else(invalid)?)?;
            self.read_formats(styles.root_element())?;
        }
        if let Some(target) = links.first(Part::Strings) {
            let strings = xml::parse(parts.get(&target).ok_or_else(invalid)?)?;
            if !is(strings.root_element(), NS_X, "sst") {
                return Err(invalid());
            }
            for entry in strings.root_element().children().filter(Node::is_element) {
                if is(entry, NS_X, "extLst") {
                    continue;
                }
                if !is(entry, NS_X, "si") {
                    return Err(invalid());
                }
                let text = self.single(links, entry)?;
                self.book.strings.push(text);
            }
        }

        let mut dates = None;
        let mut sheets = Vec::new();
        let mut names = Vec::new();
        for part in root.children().filter(Node::is_element) {
            if ns(part) == NS_MC || ns(part).starts_with(NS_MS_OFFICE) {
                // Among others, the folder the workbook was last saved in.
                continue;
            }
            if ns(part) != NS_X {
                return Err(invalid());
            }
            match part.tag_name().name() {
                "workbookPr" => dates = flag(part, "date1904")?,
                "sheets" => sheets.extend(part.children().filter(Node::is_element)),
                "definedNames" => names.extend(part.children().filter(Node::is_element)),
                "fileVersion"
                | "fileSharing"
                | "workbookProtection"
                | "bookViews"
                | "functionGroups"
                | "externalReferences"
                | "calcPr"
                | "oleSize"
                | "customWorkbookViews"
                | "pivotCaches"
                | "smartTagPr"
                | "smartTagTypes"
                | "webPublishing"
                | "fileRecoveryPr"
                | "webPublishObjects"
                | "extLst" => {}
                _ => return Err(invalid()),
            }
        }

        // Which sheets stay, and where each one moves to.
        let mut kept = Vec::new();
        let mut moved = BTreeMap::new();
        for (index, sheet) in sheets.into_iter().enumerate() {
            if !is(sheet, NS_X, "sheet") {
                return Err(invalid());
            }
            let name = sheet.attribute("name").ok_or_else(invalid)?;
            let id = sheet.attribute((NS_R, "id")).ok_or_else(invalid)?;
            let rel = links.declared.get(id).ok_or_else(invalid)?;
            let visible = sheet.attribute("state").unwrap_or("visible") == "visible";
            if visible && rel.part == Some(Part::Sheet) {
                moved.insert(index, kept.len());
                kept.push((name, id));
            } else {
                self.book.removed.push(name.to_lowercase());
            }
        }
        if kept.is_empty() {
            return Err(invalid());
        }

        // Defined names that are hidden, belong to a removed sheet or lead to anything
        // removed go too, until nothing left refers to one.
        let mut live = Vec::new();
        for name in names {
            if !is(name, NS_X, "definedName") {
                return Err(invalid());
            }
            let key = name.attribute("name").ok_or_else(invalid)?;
            let sheet = number(name, "localSheetId")?;
            let mut hidden = sheet.is_some_and(|s| !moved.contains_key(&s));
            for toggle in ["hidden", "function", "vbProcedure", "xlm"] {
                hidden |= flag(name, toggle)? == Some(true);
            }
            if hidden {
                self.book.removed.push(key.to_lowercase());
            } else {
                live.push((key, sheet, name.text().unwrap_or_default()));
            }
        }
        loop {
            let before = live.len();
            let removed = &mut self.book.removed;
            live.retain(|(key, _, formula)| {
                let keep = !formula_is_unsafe(removed, formula);
                if !keep {
                    removed.push(key.to_lowercase());
                }
                keep
            });
            if live.len() == before {
                break;
            }
        }

        let mut book = El::new(NS_X, "workbook");
        if let Some(date1904) = dates {
            book.push(
                El::new(NS_X, "workbookPr").attr("date1904", if date1904 { "1" } else { "0" }),
            );
        }
        let mut list = El::new(NS_X, "sheets");
        for (at, (name, id)) in kept.iter().enumerate() {
            let new = self.relate(links, id, Part::Sheet)?;
            let mut sheet = El::new(NS_X, "sheet")
                .attr("name", *name)
                .attr("sheetId", (at + 1).to_string());
            sheet.attrs.push((NS_R, String::from("id"), new));
            list.push(sheet);
        }
        book.push(list);
        if !live.is_empty() {
            let mut list = El::new(NS_X, "definedNames");
            for (key, sheet, formula) in live {
                let mut name = El::new(NS_X, "definedName").attr("name", key);
                if let Some(sheet) = sheet.and_then(|s| moved.get(&s)) {
                    name = name.attr("localSheetId", sheet.to_string());
                }
                name.children.push(Item::Text(formula.to_owned()));
                list.push(name);
            }
            book.push(list);
        }

        // The shared texts the remaining cells still use, and no others.
        if !self.book.string_order.is_empty() {
            let mut table = El::new(NS_X, "sst");
            for old in &self.book.string_order {
                table.push(self.book.strings.get(*old).ok_or_else(invalid)?.clone());
            }
            let spec = Part::Strings.spec();
            let name = format!("{}.xml", spec.stem);
            self.emit(
                name.clone(),
                format!("{CT_OFFICE}{}", spec.content_type),
                table.to_part(),
            );
            links.out.push((Part::Strings, name));
        }
        Ok(book)
    }

    fn read_formats(&mut self, root: Node<'_, '_>) -> Result<(), DriveError> {
        let mut blank = BTreeSet::new();
        for format in root.descendants().filter(|n| is(*n, NS_X, "numFmt")) {
            if shows_nothing(format.attribute("formatCode").ok_or_else(invalid)?) {
                if !format.parent().is_some_and(|p| is(p, NS_X, "numFmts")) {
                    // Hidden only under a condition: which cells cannot be told here.
                    return Err(invalid());
                }
                blank.insert(number(format, "numFmtId")?.ok_or_else(invalid)?);
            }
        }
        let Some(formats) = child(root, NS_X, "cellXfs") else {
            return Ok(());
        };
        let formats = formats.children().filter(|c| is(*c, NS_X, "xf"));
        for (at, format) in formats.enumerate() {
            if number(format, "numFmtId")?.is_some_and(|id| blank.contains(&id)) {
                self.book.blank_formats.insert(at);
            }
            if let Some(protection) = child(format, NS_X, "protection") {
                if flag(protection, "hidden")? == Some(true) {
                    self.book.hidden_formulas.insert(at);
                }
            }
        }
        Ok(())
    }

    fn worksheet(&mut self, links: &mut Links, root: Node<'_, '_>) -> Result<El, DriveError> {
        let mut hidden_columns = Vec::new();
        for column in root
            .children()
            .filter(|c| is(*c, NS_X, "cols"))
            .flat_map(|cols| cols.children())
            .filter(Node::is_element)
        {
            if column_is_hidden(column)? {
                let first = number(column, "min")?.ok_or_else(invalid)?;
                let last = number(column, "max")?.ok_or_else(invalid)?;
                hidden_columns.push(first..=last);
            }
        }
        if let Some(defaults) = child(root, NS_X, "sheetFormatPr") {
            if is_zero(defaults, "defaultColWidth")? || is_zero(defaults, "defaultRowHeight")? {
                return Err(invalid());
            }
        }
        let mut sheet = El::new(NS_X, "worksheet");
        for part in root.children().filter(Node::is_element) {
            match part.tag_name().name() {
                "cols" if ns(part) == NS_X => {
                    let mut cols = El::new(NS_X, "cols");
                    for column in part.children().filter(Node::is_element) {
                        if !column_is_hidden(column)? {
                            self.node(links, column, Inherited::default(), &mut cols.children)?;
                        }
                    }
                    if !cols.children.is_empty() {
                        sheet.push(cols);
                    }
                }
                "sheetData" if ns(part) == NS_X => {
                    let mut data = El::new(NS_X, "sheetData");
                    self.rows(links, part, &hidden_columns, &mut data)?;
                    sheet.push(data);
                }
                "conditionalFormatting" | "dataValidations" if ns(part) == NS_X => {
                    let mut rules = self.single(links, part)?;
                    let removed = &self.book.removed;
                    rules
                        .children
                        .retain(|rule| matches!(rule, Item::El(r) if !rule_is_unsafe(removed, r)));
                    if !rules.children.is_empty() {
                        sheet.push(rules);
                    }
                }
                _ => self.node(links, part, Inherited::default(), &mut sheet.children)?,
            }
        }
        Ok(sheet)
    }

    fn rows(
        &mut self,
        links: &mut Links,
        data: Node<'_, '_>,
        hidden_columns: &[std::ops::RangeInclusive<usize>],
        out: &mut El,
    ) -> Result<(), DriveError> {
        let mut shared = BTreeSet::new();
        let mut row_number = 0;
        for row in data.children().filter(Node::is_element) {
            if !is(row, NS_X, "row") {
                return Err(invalid());
            }
            row_number = number(row, "r")?.unwrap_or(row_number + 1);
            if flag(row, "hidden")? == Some(true) || is_zero(row, "ht")? {
                continue;
            }
            let mut clean = El::new(NS_X, "row");
            self.attributes(links, row, &mut clean)?;
            let mut column = 0;
            for cell in row.children().filter(Node::is_element) {
                if is(cell, NS_X, "extLst") {
                    continue;
                }
                if !is(cell, NS_X, "c") {
                    return Err(invalid());
                }
                column = match cell.attribute("r") {
                    Some(reference) => {
                        let (column, at) = cell_position(reference).ok_or_else(invalid)?;
                        if at != row_number {
                            return Err(invalid());
                        }
                        column
                    }
                    None => column + 1,
                };
                if hidden_columns.iter().any(|range| range.contains(&column)) {
                    continue;
                }
                if let Some(cell) = self.cell(links, cell, &mut shared)? {
                    clean.push(cell);
                }
            }
            out.push(clean);
        }
        Ok(())
    }

    /// Rebuild a cell. `shared` holds the shared formulas whose first cell was kept.
    fn cell(
        &mut self,
        links: &mut Links,
        cell: Node<'_, '_>,
        shared: &mut BTreeSet<usize>,
    ) -> Result<Option<El>, DriveError> {
        let format = number(cell, "s")?.unwrap_or(0);
        if self.book.blank_formats.contains(&format) {
            return Ok(None);
        }
        let mut clean = El::new(NS_X, "c");
        self.attributes(links, cell, &mut clean)?;
        for part in cell.children().filter(Node::is_element) {
            if ns(part) != NS_X {
                return Err(invalid());
            }
            match part.tag_name().name() {
                "f" => {
                    let text = part.text().unwrap_or_default();
                    let safe = !self.book.hidden_formulas.contains(&format)
                        && !formula_is_unsafe(&self.book.removed, text);
                    let keep = match part.attribute("t") {
                        None | Some("normal" | "array") => safe && !text.is_empty(),
                        Some("shared") => {
                            let group = number(part, "si")?.ok_or_else(invalid)?;
                            if safe && !text.is_empty() {
                                shared.insert(group);
                            }
                            safe && shared.contains(&group)
                        }
                        // A what-if table depends on cells by position.
                        Some(_) => false,
                    };
                    if keep {
                        self.node(links, part, Inherited::default(), &mut clean.children)?;
                    }
                }
                "v" if cell.attribute("t") == Some("s") => {
                    let old: usize = part
                        .text()
                        .unwrap_or_default()
                        .trim()
                        .parse()
                        .map_err(|_| invalid())?;
                    let Book {
                        strings,
                        kept_strings,
                        string_order,
                        ..
                    } = &mut self.book;
                    if old >= strings.len() {
                        return Err(invalid());
                    }
                    let new = *kept_strings.entry(old).or_insert_with(|| {
                        string_order.push(old);
                        string_order.len() - 1
                    });
                    let mut value = El::new(NS_X, "v");
                    value.children.push(Item::Text(new.to_string()));
                    clean.push(value);
                }
                "v" | "is" | "extLst" => {
                    self.node(links, part, Inherited::default(), &mut clean.children)?;
                }
                _ => return Err(invalid()),
            }
        }
        Ok(Some(clean))
    }
}
