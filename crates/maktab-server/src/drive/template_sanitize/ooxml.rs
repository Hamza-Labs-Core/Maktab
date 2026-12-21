//! Word, Excel and PowerPoint packages, rebuilt part by part.
//!
//! The cleaner starts at the main part and follows relationships. A part is copied only
//! when kept markup refers to it, is read by a real XML parser, and is written again from
//! the vocabulary in [`super::vocab`]. Part names, relationship IDs, content types and the
//! package root are generated, so nothing of the author's package layout survives.
//!
//! Alternative content is resolved first, as Office resolves it, so every check sees what
//! is shown. Hidden content is then found by what Office would draw, not by how it is
//! spelled: see [`super::word`], [`super::sheet`] and [`super::slide`].

use super::color::Theme;
use super::sheet::{self, Value};
use super::slide::{self, Frame, Layers};
use super::vocab::{self, Act};
use super::word::{self, Place, Word};
use super::xml::{
    self, child, flag, is, ns, El, Item, NS_A, NS_CT, NS_MC, NS_MS_OFFICE, NS_P, NS_PIC, NS_R,
    NS_REL, NS_W, NS_WP, NS_WPG, NS_WPS, NS_X, NS_XML,
};
use super::zip::{parse_zip_strict, write_zip_stored, ZipEntry};
use super::{image, invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::{ItemKind, TemplateRefusal};
use roxmltree::Node;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

const URI_TABLE: &str = "http://schemas.openxmlformats.org/drawingml/2006/table";
const CT_PACKAGE: &str = "application/vnd.openxmlformats-package.";
const CT_OFFICE: &str = "application/vnd.openxmlformats-officedocument.";
const NS_MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// Relationships that are understood and left out: people, comments, notes, code, data
/// sources and settings. A kind named neither here nor in [`Part::of_rel`] is refused.
const DROPPED_RELS: &str = "comments footnotes endnotes settings webSettings \
    customXml customXmlProps glossaryDocument hyperlink oleObject package chart chartsheet \
    dialogsheet diagramData diagramLayout diagramQuickStyle diagramColors notesSlide \
    notesMaster handoutMaster presProps viewProps tableStyles printerSettings calcChain \
    externalLink externalLinkPath connections queryTable drawing vmlDrawing \
    tableSingleCells pivotTable pivotCacheDefinition pivotCacheRecords tags commentAuthors \
    revisionHeaders revisionLog usernames sheetMetadata volatileDependencies xmlMaps ctrlProp \
    control video audio font slideUpdateInfo stylesWithEffects customProperty \
    attachedTemplate";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part {
    Document,
    Header,
    Footer,
    WordStyles,
    Numbering,
    Fonts,
    Theme,
    Workbook,
    Sheet,
    SheetStyles,
    Strings,
    Table,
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
            (Part::Document, "header") => Part::Header,
            (Part::Document, "footer") => Part::Footer,
            (Part::Workbook, "styles") => Part::SheetStyles,
            (Part::Workbook, "worksheet") => Part::Sheet,
            (Part::Workbook, "sharedStrings") => Part::Strings,
            (Part::Sheet, "table") => Part::Table,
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
            Part::Header => spec(
                "header",
                "word/header",
                "wordprocessingml.header+xml",
                (NS_W, "hdr"),
            ),
            Part::Footer => spec(
                "footer",
                "word/footer",
                "wordprocessingml.footer+xml",
                (NS_W, "ftr"),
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
            Part::Table => spec(
                "table",
                "xl/tables/table",
                "spreadsheetml.table+xml",
                (NS_X, "table"),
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
            Part::Theme
                | Part::Sheet
                | Part::Table
                | Part::Slide
                | Part::Layout
                | Part::Master
                | Part::Image
                | Part::Header
                | Part::Footer
        )
    }

    fn is_slide_like(self) -> bool {
        matches!(self, Part::Slide | Part::Layout | Part::Master)
    }
}

/// Clean a package of `kind`.
pub(super) fn clean(kind: ItemKind, raw: &[u8]) -> Result<Vec<u8>, DriveError> {
    let (main, folder, source) = match kind {
        ItemKind::Nosos => (Part::Document, "word", "word/document.xml"),
        ItemKind::Jadawel => (Part::Workbook, "xl", "xl/workbook.xml"),
        ItemKind::Shara2e7 => (Part::Presentation, "ppt", "ppt/presentation.xml"),
        _ => return Err(refuse(TemplateRefusal::NotSupported)),
    };
    // Part names are compared without case, as Office compares them.
    let mut parts = BTreeMap::new();
    for entry in parse_zip_strict(raw)? {
        let name = entry.name.to_lowercase();
        if name.starts_with('/')
            || name.contains('\\')
            || name.split('/').any(|segment| matches!(segment, "." | ".."))
        {
            return Err(invalid());
        }
        // A part that can't be read is refused only if the template uses it: parts
        // that are left out (comments, macros, properties) may hold anything.
        let data = if name.ends_with(".xml") || name.ends_with(".rels") {
            xml::resolve_alternatives(&entry.data)
        } else {
            Ok(entry.data)
        };
        if parts.insert(name, data).is_some() {
            return Err(invalid());
        }
    }
    if !parts.contains_key(source) {
        return Err(invalid());
    }
    let mut cleaner = Cleaner {
        folder,
        parts: Rc::new(Package(parts)),
        done: BTreeMap::new(),
        out: Vec::new(),
        types: Vec::new(),
        numbers: BTreeMap::new(),
        word: Word::default(),
        kept_lists: BTreeSet::new(),
        book: Book::default(),
        frame: None,
        used_layouts: BTreeSet::new(),
        presentation: None,
    };
    let main = cleaner.part(source, main)?;
    Ok(cleaner.finish(&main))
}

struct Rel {
    /// `None` for a relationship that is left out, and for any external one.
    part: Option<Part>,
    /// The full relationship type.
    kind: String,
    external: bool,
    target: String,
}

/// The relationships of the part being cleaned: what the source declared, and what the
/// rebuilt part uses.
struct Links {
    part: Part,
    declared: BTreeMap<String, Rel>,
    used: BTreeMap<String, String>,
    out: Vec<(Part, String)>,
    /// Links to web pages and mail addresses that stay: type and address.
    external: Vec<(String, String)>,
}

impl Links {
    fn first(&self, part: Part) -> Option<String> {
        self.declared
            .values()
            .find(|rel| rel.part == Some(part))
            .map(|rel| rel.target.clone())
    }

    fn of_kind(&self, suffix: &str) -> Option<String> {
        self.declared
            .values()
            .find(|rel| !rel.external && rel.kind.ends_with(suffix))
            .map(|rel| rel.target.clone())
    }
}

/// What the markup around a node gives it.
#[derive(Clone, Copy, Default)]
struct Inherited {
    word: Place,
    /// Text that is left out here: a layout no slide uses, or a master's placeholder.
    strip: bool,
}

struct Cleaner {
    folder: &'static str,
    parts: Rc<Package>,
    /// Source part to generated name.
    done: BTreeMap<String, String>,
    out: Vec<ZipEntry>,
    types: Vec<(String, String)>,
    numbers: BTreeMap<&'static str, usize>,
    word: Word,
    kept_lists: BTreeSet<String>,
    book: Book,
    /// How the slide, layout or master being cleaned is drawn.
    frame: Option<Rc<Frame>>,
    used_layouts: BTreeSet<String>,
    presentation: Option<String>,
}

/// The parts of a package, each with its alternative content resolved, or the reason it
/// can't be read.
struct Package(BTreeMap<String, Result<Vec<u8>, DriveError>>);

impl Package {
    fn contains_key(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// The bytes of part `name`, if the package has it.
    fn get(&self, name: &str) -> Option<Result<&[u8], DriveError>> {
        self.0
            .get(name)
            .map(|data| data.as_deref().map_err(|error| *error))
    }

    /// The bytes of part `name`, which the template uses.
    fn load(&self, name: &str) -> Result<&[u8], DriveError> {
        self.get(name).ok_or_else(invalid)?
    }
}

impl Cleaner {
    fn bytes(&self, name: &str) -> Result<Rc<Package>, DriveError> {
        if self.parts.contains_key(name) {
            Ok(Rc::clone(&self.parts))
        } else {
            Err(invalid())
        }
    }

    /// Clean one part and everything it uses. Returns its generated name.
    fn part(&mut self, source: &str, part: Part) -> Result<String, DriveError> {
        if let Some(name) = self.done.get(source) {
            return Ok(name.clone());
        }
        let parts = self.bytes(source)?;
        let bytes = parts.load(source)?;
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
        let saved_frame = self.frame.clone();
        match part {
            Part::Document => self.read_word(&links, root)?,
            Part::Presentation => {
                self.presentation = Some(source.to_owned());
                self.find_used_layouts(&links, root)?;
            }
            Part::Numbering => self.keep_lists(root),
            _ if part.is_slide_like() => {
                self.frame = Some(Rc::new(self.frame_of(&links, root)?));
            }
            _ => {}
        }
        let mut inherited = Inherited::default();
        if part == Part::Layout && !self.used_layouts.contains(source) {
            inherited.strip = true;
        }
        let tree = match part {
            Part::Workbook => self.workbook(&mut links, root)?,
            Part::Sheet => self.worksheet(&mut links, root)?,
            Part::Table => self.table(root)?,
            _ => self.single(&mut links, root, inherited)?,
        };
        self.frame = saved_frame;
        for wanted in part.implied() {
            if let Some(target) = links.first(*wanted) {
                let name = self.part(&target, *wanted)?;
                links.out.push((*wanted, name));
            }
        }
        if !links.out.is_empty() || !links.external.is_empty() {
            let (dir, file) = name.rsplit_once('/').ok_or_else(invalid)?;
            self.out.push(ZipEntry {
                name: format!("{dir}/_rels/{file}.rels"),
                data: relationships(&name, &links.out, &links.external),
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
    fn single(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        inherited: Inherited,
    ) -> Result<El, DriveError> {
        let mut rebuilt = Vec::new();
        self.node(links, node, inherited, &mut rebuilt)?;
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
            let doc = xml::parse(bytes?)?;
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
                    return Err(refuse(TemplateRefusal::Unknown));
                }
                let rel = Rel {
                    part: known.filter(|_| !external),
                    kind: kind.to_owned(),
                    external,
                    target: if external {
                        target.to_owned()
                    } else {
                        resolve(dir, target)
                    },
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
            external: Vec::new(),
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
        let target = rel.target.clone();
        let name = self.part(&target, want)?;
        links.out.push((want, name));
        let new = format!("rId{}", links.out.len());
        links.used.insert(id.to_owned(), new.clone());
        Ok(new)
    }

    /// Parse a part another one leads to.
    fn with_part<T>(
        &self,
        name: Option<&str>,
        read: impl FnOnce(Option<Node<'_, '_>>) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let Some(name) = name else {
            return read(None);
        };
        let parts = Rc::clone(&self.parts);
        let doc = xml::parse(parts.load(name)?)?;
        read(Some(doc.root_element()))
    }

    fn read_word(&mut self, links: &Links, root: Node<'_, '_>) -> Result<(), DriveError> {
        let parts = Rc::clone(&self.parts);
        let parse = |name: Option<String>| -> Result<Option<roxmltree::Document<'_>>, DriveError> {
            name.map(|n| xml::parse(parts.load(&n)?)).transpose()
        };
        let styles = parse(links.first(Part::WordStyles))?;
        let effects = parse(links.of_kind("/stylesWithEffects"))?;
        let theme = parse(links.first(Part::Theme))?;
        self.word = Word::read(
            styles.as_ref().map(|d| d.root_element()),
            effects.as_ref().map(|d| d.root_element()),
            theme.as_ref().map(|d| d.root_element()),
            root,
        )?;
        if let Some(theme) = &theme {
            self.word.use_theme_fonts(theme.root_element());
        }
        Ok(())
    }

    /// The lists still used, and the list definitions they and the kept styles need.
    fn keep_lists(&mut self, root: Node<'_, '_>) {
        let mut kept = BTreeSet::new();
        for num in root.children().filter(|c| is(*c, NS_W, "num")) {
            let id = num.attribute((NS_W, "numId")).unwrap_or_default();
            if self.word.used_lists.contains(id) {
                if let Some(abstract_id) =
                    child(num, NS_W, "abstractNumId").and_then(|a| a.attribute((NS_W, "val")))
                {
                    kept.insert(abstract_id.to_owned());
                }
            }
        }
        for list in root.children().filter(|c| is(*c, NS_W, "abstractNum")) {
            for link in ["styleLink", "numStyleLink"] {
                if let Some(style) =
                    child(list, NS_W, link).and_then(|l| l.attribute((NS_W, "val")))
                {
                    if self.word.style_kept(style) {
                        if let Some(id) = list.attribute((NS_W, "abstractNumId")) {
                            kept.insert(id.to_owned());
                        }
                    }
                }
            }
        }
        self.kept_lists = kept;
    }

    /// Which layouts the shown slides use: the text of the others is left out.
    fn find_used_layouts(&mut self, links: &Links, root: Node<'_, '_>) -> Result<(), DriveError> {
        let slides = child(root, NS_P, "sldIdLst")
            .into_iter()
            .flat_map(|l| l.children())
            .filter(|c| is(*c, NS_P, "sldId"));
        for slide in slides {
            let id = slide.attribute((NS_R, "id")).ok_or_else(invalid)?;
            let rel = links.declared.get(id).ok_or_else(invalid)?;
            if rel.part != Some(Part::Slide) || self.slide_is_hidden(links, slide)? {
                continue;
            }
            let slide_links = self.links(&rel.target, Part::Slide)?;
            if let Some(layout) = slide_links.first(Part::Layout) {
                self.used_layouts.insert(layout);
            }
        }
        Ok(())
    }

    /// How a slide, layout or master draws: its layout, master, theme and the slide size.
    fn frame_of(&self, links: &Links, root: Node<'_, '_>) -> Result<Frame, DriveError> {
        let layout = match links.part {
            Part::Slide => links.first(Part::Layout),
            _ => None,
        };
        let master = match links.part {
            Part::Layout => links.first(Part::Master),
            Part::Slide => match &layout {
                Some(layout) => self.links(layout, Part::Layout)?.first(Part::Master),
                None => None,
            },
            _ => None,
        };
        let theme = match (&master, links.part) {
            (Some(master), _) => self.links(master, Part::Master)?.first(Part::Theme),
            (None, Part::Master) => links.first(Part::Theme),
            _ => None,
        };
        let presentation = self.presentation.clone();
        let table_styles = match &presentation {
            Some(p) => self.links(p, Part::Presentation)?.of_kind("/tableStyles"),
            None => None,
        };
        self.with_part(layout.as_deref(), |layout| {
            self.with_part(master.as_deref(), |master| {
                self.with_part(theme.as_deref(), |theme| {
                    self.with_part(presentation.as_deref(), |presentation| {
                        self.with_part(table_styles.as_deref(), |table_styles| {
                            Ok(Frame::build(&Layers {
                                part: root,
                                layout,
                                master,
                                theme,
                                presentation,
                                table_styles,
                            }))
                        })
                    })
                })
            })
        })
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
            return Err(refuse(TemplateRefusal::Unknown));
        }
        if namespace.starts_with(NS_MS_OFFICE) && namespace != NS_WPS && namespace != NS_WPG {
            // Office's extensions are left out. Those that decide what a run shows are
            // judged with its properties.
            return Ok(());
        }
        let vocab = vocab::of(namespace).ok_or_else(|| refuse(foreign(namespace)))?;

        if namespace == NS_W && !self.word_keeps(links, node, &mut inherited, out)? {
            return Ok(());
        }
        if namespace == NS_WP
            && matches!(name, "inline" | "anchor")
            && self.word.drawing_hidden(node, inherited.word)?
        {
            return Ok(());
        }
        if namespace == NS_WPS && name == "wsp" {
            match self.word.shape(node)? {
                Some(place) => inherited.word = place,
                None => return Ok(()),
            }
        }
        if namespace == NS_X && links.part == Part::SheetStyles && !self.style_sheet_keeps(node) {
            return Ok(());
        }
        if links.part.is_slide_like() {
            if let Some(frame) = self.frame.clone() {
                if namespace == NS_P
                    && matches!(name, "sp" | "pic" | "graphicFrame" | "grpSp" | "cxnSp")
                {
                    if frame.shape_hidden(node) {
                        return Ok(());
                    }
                    if links.part == Part::Master && slide::is_placeholder(node) {
                        // The master's placeholder text is a prompt no slide shows.
                        inherited.strip = true;
                    }
                }
                if namespace == NS_A
                    && matches!(name, "r" | "fld")
                    && (inherited.strip || frame.run_hidden(node)?)
                {
                    return Ok(());
                }
            }
        }
        if object_is_hidden(node)? {
            return Ok(());
        }
        if is(node, NS_A, "graphicData") {
            let uri = node.attribute("uri").unwrap_or_default();
            if uri != NS_PIC && uri != URI_TABLE && uri != NS_WPS && uri != NS_WPG {
                return Err(refuse(graphic(uri)));
            }
        }
        if is(node, NS_P, "sldId") && self.slide_is_hidden(links, node)? {
            return Ok(());
        }
        match vocab.element(name) {
            Act::Keep => {}
            Act::Drop => return Ok(()),
            Act::Unwrap => return self.children(links, node, inherited, out),
            Act::Refuse => return Err(refuse(self.refusal_of(links, node))),
        }
        let mut el = El::new(vocab.ns, name);
        self.attributes(links, node, &mut el)?;
        if vocab.holds_text(name) {
            set_text(&mut el, node)?;
        } else {
            self.children(links, node, inherited, &mut el.children)?;
        }
        if namespace == NS_W {
            self.word_uses(&el);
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

    /// Whether a Word element stays, and what it gives the markup inside it. Some elements
    /// are written here instead.
    fn word_keeps(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        inherited: &mut Inherited,
        out: &mut Vec<Item>,
    ) -> Result<bool, DriveError> {
        let value = |name: &str| node.attribute((NS_W, name)).unwrap_or_default();
        match node.tag_name().name() {
            "r" if self.word.run_hidden(node, inherited.word)? => return Ok(false),
            "p" => inherited.word = self.word.paragraph(node, inherited.word)?,
            "tbl" => inherited.word = self.word.table(node, inherited.word),
            "tr" => {
                if row_is_hidden(node)? {
                    return Ok(false);
                }
                inherited.word = self.word.row(node, inherited.word)?;
            }
            "tc" => {
                let properties = child(node, NS_W, "tcPr");
                if properties.is_some_and(|p| child(p, NS_W, "cellDel").is_some()) {
                    // A cell deleted under tracking: keep the grid, not the text.
                    let mut cell = El::new(NS_W, "tc");
                    if let Some(properties) = properties {
                        self.node(links, properties, *inherited, &mut cell.children)?;
                    }
                    cell.push(El::new(NS_W, "p"));
                    out.push(Item::El(cell));
                    return Ok(false);
                }
                inherited.word = self.word.cell(node, inherited.word)?;
            }
            "hyperlink" => {
                self.hyperlink(links, node, *inherited, out)?;
                return Ok(false);
            }
            "style" if links.part == Part::WordStyles => {
                return Ok(self.word.style_kept(value("styleId")));
            }
            "num" if links.part == Part::Numbering => {
                return Ok(self.word.used_lists.contains(value("numId")));
            }
            "abstractNum" if links.part == Part::Numbering => {
                return Ok(self.kept_lists.contains(value("abstractNumId")));
            }
            "lvlText" if links.part == Part::Numbering => {
                let level = node.ancestors().find(|a| is(*a, NS_W, "lvl"));
                if let Some(level) = level {
                    if self.word.level_hidden(level)? {
                        let mut empty = El::new(NS_W, "lvlText");
                        empty.attrs.push((NS_W, String::from("val"), String::new()));
                        out.push(Item::El(empty));
                        return Ok(false);
                    }
                }
            }
            "font" if links.part == Part::Fonts => {
                return Ok(self.word.used_fonts.contains(value("name")));
            }
            _ => {}
        }
        Ok(true)
    }

    /// Remember the styles, lists and fonts that kept Word markup uses.
    fn word_uses(&mut self, el: &El) {
        match el.name.as_str() {
            "pStyle" | "rStyle" | "tblStyle" => {
                if let Some(id) = el.value("val") {
                    self.word.used_styles.insert(id.to_owned());
                }
            }
            "numId" => {
                if let Some(id) = el.value("val") {
                    self.word.used_lists.insert(id.to_owned());
                }
            }
            "rFonts" => {
                for (_, key, value) in &el.attrs {
                    if matches!(key.as_str(), "ascii" | "hAnsi" | "eastAsia" | "cs") {
                        self.word.used_fonts.insert(value.clone());
                    }
                }
            }
            _ => {}
        }
    }

    /// A link stays when the reader can see where it goes: its text shows the web page or
    /// mail address. Otherwise only its text stays.
    fn hyperlink(
        &mut self,
        links: &mut Links,
        node: Node<'_, '_>,
        inherited: Inherited,
        out: &mut Vec<Item>,
    ) -> Result<(), DriveError> {
        let mut inner = Vec::new();
        self.children(links, node, inherited, &mut inner)?;
        let target = node
            .attribute((NS_R, "id"))
            .and_then(|id| links.declared.get(id))
            .filter(|rel| rel.external && rel.kind.ends_with("/hyperlink"))
            .map(|rel| rel.target.clone());
        let shown: String = inner
            .iter()
            .map(|item| match item {
                Item::El(el) => el.text(),
                Item::Text(text) => text.clone(),
            })
            .collect();
        match target.filter(|t| link_is_shown(t, &shown)) {
            Some(target) => {
                links.external.push((String::from("hyperlink"), target));
                let id = format!("rIdLink{}", links.external.len());
                let mut el = El::new(NS_W, "hyperlink");
                el.attrs.push((NS_R, String::from("id"), id));
                el.children = inner;
                out.push(Item::El(el));
            }
            None => out.extend(inner),
        }
        Ok(())
    }

    /// Number formats no format uses, and the names of custom cell styles, are left out.
    fn style_sheet_keeps(&self, node: Node<'_, '_>) -> bool {
        match node.tag_name().name() {
            "numFmt" if node.parent().is_some_and(|p| is(p, NS_X, "numFmts")) => node
                .attribute("numFmtId")
                .is_some_and(|id| self.book.used_numbers.contains(id)),
            "cellStyle" => node.attribute("builtinId").is_some(),
            _ => true,
        }
    }

    fn refusal_of(&self, links: &Links, node: Node<'_, '_>) -> TemplateRefusal {
        match (ns(node), node.tag_name().name()) {
            (NS_W, _) => word::refusal(node),
            (NS_X, "drawing") => {
                let chart = node
                    .attribute((NS_R, "id"))
                    .and_then(|id| links.declared.get(id))
                    .and_then(|rel| self.parts.get(&rel.target))
                    .and_then(Result::ok)
                    .is_some_and(|bytes| {
                        String::from_utf8_lossy(bytes).contains("drawingml/2006/chart")
                    });
                if chart {
                    TemplateRefusal::Chart
                } else {
                    TemplateRefusal::SheetDrawing
                }
            }
            (NS_X, "oleObjects" | "controls") | (NS_P, "oleObj" | "controls") => {
                TemplateRefusal::EmbeddedObject
            }
            (NS_A, "videoFile" | "audioFile" | "wavAudioFile" | "quickTimeFile" | "audioCd") => {
                TemplateRefusal::EmbeddedObject
            }
            // Text that flows on from another text box, and a chart or table in a group.
            (NS_WPS, "linkedTxbx") | (NS_WPG, "graphicFrame") => TemplateRefusal::TextBox,
            _ => TemplateRefusal::Unknown,
        }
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
                    ("id", "headerReference") => Part::Header,
                    ("id", "footerReference") => Part::Footer,
                    ("id", "tablePart") => Part::Table,
                    _ => return Err(refuse(TemplateRefusal::Unknown)),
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
                return Err(refuse(TemplateRefusal::Unknown));
            }
            match vocab.attribute(key) {
                Act::Keep => {}
                Act::Drop => continue,
                _ => return Err(refuse(TemplateRefusal::Unknown)),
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
                // What a picture shows, for people who cannot see it. A file name or a path
                // says nothing of that and often names a person or a place.
                ("descr", _) if !describes_picture(node) => continue,
                ("descr", _) => match description(value) {
                    Some(value) => value,
                    None => continue,
                },
                ("val" | "eastAsia" | "bidi", "lang") if namespace == NS_W => {
                    if !word::language_tag(value) {
                        continue;
                    }
                    value.to_owned()
                }
                ("lang" | "altLang", _) if namespace == NS_A => {
                    if !word::language_tag(value) {
                        continue;
                    }
                    value.to_owned()
                }
                _ => value.to_owned(),
            };
            el.attrs.push((own, key.to_owned(), value));
        }
        Ok(())
    }

    fn slide_is_hidden(&self, links: &Links, node: Node<'_, '_>) -> Result<bool, DriveError> {
        let id = node.attribute((NS_R, "id")).ok_or_else(invalid)?;
        let rel = links.declared.get(id).ok_or_else(invalid)?;
        let doc = xml::parse(self.parts.load(&rel.target)?)?;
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

/// What a namespace the cleaner has no vocabulary for holds, for the person.
fn foreign(namespace: &str) -> TemplateRefusal {
    if namespace == NS_MATH {
        TemplateRefusal::Equation
    } else if namespace.starts_with("urn:schemas-microsoft-com:") {
        TemplateRefusal::TextBox
    } else if namespace.contains("/drawingml/2006/chart") {
        TemplateRefusal::Chart
    } else if namespace.contains("/drawingml/2006/diagram") {
        TemplateRefusal::SmartArt
    } else {
        TemplateRefusal::Unknown
    }
}

/// What a graphic other than a picture or a table is, for the person.
fn graphic(uri: &str) -> TemplateRefusal {
    if uri.contains("chart") {
        TemplateRefusal::Chart
    } else if uri.contains("diagram") {
        TemplateRefusal::SmartArt
    } else if uri.contains("/ole") || uri.contains("media") {
        TemplateRefusal::EmbeddedObject
    } else if uri.contains("wordprocessingShape")
        || uri.contains("wordprocessingGroup")
        || uri.contains("wordprocessingCanvas")
        || uri.contains("ink")
    {
        TemplateRefusal::TextBox
    } else {
        TemplateRefusal::Unknown
    }
}

/// A picture description, unless it is a file name or a path.
/// Whether `node` (a `cNvPr` or `docPr`) names a picture. Only a picture keeps its
/// description: on a shape or a table it is text that is never drawn.
fn describes_picture(node: Node<'_, '_>) -> bool {
    match node.tag_name().name() {
        "cNvPr" => node
            .parent_element()
            .is_some_and(|p| p.tag_name().name() == "nvPicPr"),
        "docPr" => node.parent_element().is_some_and(|frame| {
            frame.descendants().any(|d| {
                d.tag_name().name() == "graphicData"
                    && d.attribute("uri")
                        == Some("http://schemas.openxmlformats.org/drawingml/2006/picture")
            })
        }),
        _ => false,
    }
}

fn description(value: &str) -> Option<String> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let file = value.contains(['\\', '/'])
        || [
            ".jpg", ".jpeg", ".png", ".gif", ".bmp", ".tif", ".tiff", ".webp", ".heic", ".svg",
            ".emf", ".wmf",
        ]
        .iter()
        .any(|e| lower.ends_with(e));
    if value.is_empty() || file || value.chars().any(char::is_control) {
        return None;
    }
    Some(value.chars().take(1000).collect())
}

/// Whether the text of a link shows where it goes.
fn link_is_shown(target: &str, shown: &str) -> bool {
    let plain = |text: &str| {
        let mut text = text.trim().to_lowercase();
        for prefix in ["mailto:", "https://", "http://", "www."] {
            if let Some(rest) = text.strip_prefix(prefix) {
                text = rest.to_owned();
            }
        }
        text.trim_end_matches('/').to_owned()
    };
    let lower = target.trim().to_lowercase();
    let safe = (lower.starts_with("https://") || lower.starts_with("http://"))
        && !lower.split('/').nth(2).unwrap_or_default().contains('@')
        || lower.starts_with("mailto:") && !lower.contains('?');
    safe && !plain(shown).is_empty() && plain(target) == plain(shown)
}

fn relationships(
    source: &str,
    targets: &[(Part, String)],
    external: &[(String, String)],
) -> Vec<u8> {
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
    for (at, (kind, target)) in external.iter().enumerate() {
        root.push(
            El::new(NS_REL, "Relationship")
                .attr("Id", format!("rIdLink{}", at + 1))
                .attr("Type", format!("{NS_R}/{kind}"))
                .attr("Target", target.as_str())
                .attr("TargetMode", "External"),
        );
    }
    root.to_part()
}

/// The part a relationship target names: relative to `dir`, with `%` escapes decoded and
/// without case, as Office reads it.
fn resolve(dir: &str, target: &str) -> String {
    let target = percent_decode(target);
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
    segments.join("/").to_lowercase()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            if let Some(byte) = text
                .get(at + 1..at + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(byte);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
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
        (NS_WPS, "wsp") => child(node, NS_WPS, "cNvPr"),
        (NS_WPG, "wgp" | "grpSp") => child(node, NS_WPG, "cNvPr"),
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

/// A hidden table row, or one deleted under tracking.
fn row_is_hidden(row: Node<'_, '_>) -> Result<bool, DriveError> {
    let Some(properties) = child(row, NS_W, "trPr") else {
        return Ok(false);
    };
    if child(properties, NS_W, "del").is_some() {
        return Ok(true);
    }
    child(properties, NS_W, "hidden").map_or(Ok(false), word::toggle)
}

// ---------------------------------------------------------------------------
// Excel
// ---------------------------------------------------------------------------

type Ranges = Vec<sheet::Range>;

#[derive(Default)]
struct Book {
    /// The source text table, cleaned, and the new place of each text still in use, with
    /// the runs left out of it.
    strings: Vec<El>,
    kept_strings: BTreeMap<(usize, Vec<bool>), usize>,
    string_order: Vec<(usize, Vec<bool>)>,
    look: sheet::Look,
    used_numbers: BTreeSet<String>,
    /// Cell formats that hide their formula.
    hidden_formulas: BTreeSet<usize>,
    /// Removed sheets, tables and defined names, tracked by scope.
    removed: RemovedNames,
    /// Original 0-based index of the worksheet currently being cleaned.
    current_sheet: Option<usize>,
    /// The text of each cell kept in the sheet being cleaned, by column and row.
    shown: BTreeMap<(usize, usize), String>,
    /// The text of the last cell kept.
    last_text: String,
    /// Scoped defined names `(localSheetId, lowercased_name)` whose formula may bring text.
    text_names: BTreeSet<(Option<usize>, String)>,
}

/// Names removed from the workbook, separated by scope so a worksheet-local defined name
/// on one sheet never collides with an identically named local definition on another sheet.
#[derive(Default)]
struct RemovedNames {
    /// Lowercased names of removed sheets and tables (always unsafe in any formula).
    sheets_and_tables: Vec<String>,
    /// Lowercased removed workbook-scoped (`localSheetId` absent) defined names.
    workbook_names: BTreeSet<String>,
    /// Lowercased removed worksheet-local defined names, keyed by original sheet index.
    local_names: BTreeMap<usize, BTreeSet<String>>,
    /// Lowercased surviving worksheet-local defined names, keyed by original sheet index.
    live_local_names: BTreeMap<usize, BTreeSet<String>>,
    /// Lowercased names of surviving worksheets, keyed by original sheet index.
    kept_sheets: BTreeMap<usize, String>,
}

impl RemovedNames {
    fn has_live_local(&self, sheet: usize, name: &str) -> bool {
        self.live_local_names
            .get(&sheet)
            .is_some_and(|names| names.contains(name))
            && !self
                .local_names
                .get(&sheet)
                .is_some_and(|names| names.contains(name))
    }

    fn formula_is_unsafe(&self, current_sheet: Option<usize>, formula: &str) -> bool {
        if formula_is_unsafe(&self.sheets_and_tables, formula) {
            return true;
        }
        let lower = formula.to_lowercase();
        if self.workbook_names.iter().any(|name| {
            let shadowed = current_sheet.is_some_and(|s| self.has_live_local(s, name));
            !shadowed && mentions_unqualified(&lower, name)
        }) {
            return true;
        }
        for (&owner, names) in &self.local_names {
            if current_sheet == Some(owner) {
                if names.iter().any(|name| {
                    mentions_unqualified(&lower, name)
                        || self
                            .kept_sheets
                            .get(&owner)
                            .is_some_and(|s| mentions_qualified(&lower, s, name))
                }) {
                    return true;
                }
            } else if let Some(sheet_name) = self.kept_sheets.get(&owner) {
                if names
                    .iter()
                    .any(|name| mentions_qualified(&lower, sheet_name, name))
                {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Clone, Copy, Debug)]
struct FormulaText {
    /// Whether the formula introduces text of its own (quoted string, `&`, text function
    /// or text-bringing defined name).
    brings_text: bool,
    /// Whether the formula can evaluate to a text value (as opposed to strictly numeric
    /// functions like `SUMIF`/`COUNTIF` that only take string criteria).
    yields_text: bool,
}

/// What a sheet hides by its layout.
#[derive(Default)]
struct SheetPlan {
    hidden_columns: Vec<std::ops::RangeInclusive<usize>>,
    /// Columns no `col` sets are hidden too.
    default_column_hidden: bool,
    shown_columns: Vec<std::ops::RangeInclusive<usize>>,
    /// Rows without a height of their own are hidden.
    default_row_hidden: bool,
    merged: Ranges,
    /// Cells a conditional format may hide.
    ruled: Ranges,
}

/// Whether a formula names something that was removed, another workbook, a link or a data
/// exchange channel. The stored result of such a formula is kept without it.
pub(super) fn formula_is_unsafe(removed: &[String], formula: &str) -> bool {
    if formula.contains('|')
        || formula.contains("://")
        || formula.contains("#REF!")
        || names_other_workbook(formula)
    {
        return true;
    }
    let lower = formula.to_lowercase();
    removed.iter().any(|name| {
        mentions(&lower, name)
            || (name.contains('\'') && mentions(&lower, &name.replace('\'', "''")))
    })
}

/// A table column name as its header cell shows it: Excel writes a line break as
/// `_x000a_`.
fn unescape_column(name: &str) -> String {
    name.replace("_x000a_", "\n").replace("_x000d_", "\r")
}

/// Whether `name` is one of the table styles Excel brings.
fn built_in_table_style(name: &str) -> bool {
    ["TableStyleLight", "TableStyleMedium", "TableStyleDark"]
        .iter()
        .any(|stem| {
            name.strip_prefix(stem).is_some_and(|n| {
                !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit())
            })
        })
}

/// Functions that make text, from numbers or from other text: a formula that calls one can
/// spell out what no cell shows.
const TEXT_FUNCTIONS: &str = "CHAR UNICHAR CODE CONCAT CONCATENATE TEXTJOIN TEXT REPT T LEFT \
    LEFTB RIGHT RIGHTB MID MIDB UPPER LOWER PROPER SUBSTITUTE REPLACE REPLACEB TRIM CLEAN \
    FIXED DOLLAR BAHTTEXT HYPERLINK INDIRECT ADDRESS CELL INFO FORMULATEXT ENCODEURL \
    WEBSERVICE FILTERXML VALUETOTEXT ARRAYTOTEXT TEXTBEFORE TEXTAFTER TEXTSPLIT NUMBERSTRING \
    DBCS ASC JIS PHONETIC ROMAN BASE DEC2BIN DEC2HEX DEC2OCT HEX2BIN HEX2OCT OCT2BIN OCT2HEX \
    BIN2HEX BIN2OCT COMPLEX IMSUM IMSUB IMPRODUCT IMDIV IMPOWER IMSQRT IMEXP IMLN IMLOG10 \
    IMLOG2 IMSIN IMCOS IMTAN IMSEC IMCSC IMCOT IMSINH IMCOSH IMSECH IMCSCH IMCONJUGATE \
    IMARGUMENT IMREAL IMAGINARY CHOOSE SWITCH LAMBDA LET XLOOKUP VLOOKUP HLOOKUP LOOKUP INDEX \
    REGEXEXTRACT REGEXREPLACE TRANSLATE DETECTLANGUAGE IMAGE";

/// Functions that always evaluate to a number, boolean or error — never text — even when
/// given string criteria such as `SUMIF(A1:A10,"Paid",B1:B10)`.
const NUMERIC_FUNCTIONS: &str = "SUMIF SUMIFS COUNTIF COUNTIFS AVERAGEIF AVERAGEIFS \
    MAXIFS MINIFS DSUM DCOUNT DCOUNTA DAVERAGE DMAX DMIN DPRODUCT DSTDEV DSTDEVP \
    DVAR DVARP MATCH XMATCH FIND FINDB SEARCH SEARCHB LEN LENB EXACT \
    ISNUMBER ISTEXT ISBLANK ISERROR ISERR ISNA ISLOGICAL ISNONTEXT \
    DATEDIF YEARFRAC NETWORKDAYS WORKDAY COUNT COUNTA COUNTBLANK SUM SUMPRODUCT \
    AVERAGE MIN MAX SUBTOTAL AGGREGATE N VALUE NUMBERVALUE DATEVALUE TIMEVALUE";

fn is_numeric_function(raw: &str) -> bool {
    if raw.starts_with("_XLUDF.") {
        return false;
    }
    let name = raw
        .trim_start_matches("_XLFN.")
        .trim_start_matches("_XLWS.");
    NUMERIC_FUNCTIONS
        .split_ascii_whitespace()
        .any(|f| f == name)
}

fn is_text_function(raw: &str) -> bool {
    if raw.starts_with("_XLUDF.") {
        return true;
    }
    let name = raw
        .trim_start_matches("_XLFN.")
        .trim_start_matches("_XLWS.");
    TEXT_FUNCTIONS.split_ascii_whitespace().any(|f| f == name)
}

fn calls_text_function(plain: &str) -> bool {
    let upper = plain.to_uppercase();
    let mut word = String::new();
    for c in upper.chars() {
        if c.is_alphanumeric() || c == '_' || c == '.' {
            word.push(c);
            continue;
        }
        if c == '(' && is_text_function(&word) {
            return true;
        }
        word.clear();
    }
    false
}

fn mentions_text_name(
    text_names: &BTreeSet<(Option<usize>, String)>,
    removed: &RemovedNames,
    current_sheet: Option<usize>,
    lower_formula: &str,
) -> bool {
    text_names.iter().any(|(scope, name)| match scope {
        None => {
            let shadowed_by_nontext = current_sheet.is_some_and(|s| {
                removed.has_live_local(s, name) && !text_names.contains(&(Some(s), name.clone()))
            });
            !shadowed_by_nontext && mentions_unqualified(lower_formula, name)
        }
        Some(owner) => {
            if current_sheet == Some(*owner) {
                mentions_unqualified(lower_formula, name)
                    || removed
                        .kept_sheets
                        .get(owner)
                        .is_some_and(|s| mentions_qualified(lower_formula, s, name))
            } else {
                removed
                    .kept_sheets
                    .get(owner)
                    .is_some_and(|sheet_name| mentions_qualified(lower_formula, sheet_name, name))
            }
        }
    })
}

fn strip_quoted_text(formula: &str) -> String {
    let mut plain = String::new();
    let mut inside = false;
    for c in formula.chars() {
        if c == '"' {
            inside = !inside;
            plain.push(' ');
        } else if !inside {
            plain.push(c);
        }
    }
    plain
}

/// Whether a formula may bring text no cell shows: a quoted text that is not empty, text
/// joined with `&`, a function that makes text, or a defined name in `text_names`.
fn brings_text(
    text_names: &BTreeSet<(Option<usize>, String)>,
    removed: &RemovedNames,
    current_sheet: Option<usize>,
    formula: &str,
) -> bool {
    if holds_text(formula) {
        return true;
    }
    let plain = strip_quoted_text(formula);
    if plain.contains('&') || calls_text_function(&plain) {
        return true;
    }
    let lower = formula.to_lowercase();
    mentions_text_name(text_names, removed, current_sheet, &lower)
}

/// Whether a formula can evaluate to a text value. Fails closed (`true`) on any text
/// function, `_XLUDF.`, text-bringing defined name, unbalanced quotes/parentheses, or any
/// non-empty string literal / `&` outside a provably numeric function call.
fn formula_yields_text(
    text_names: &BTreeSet<(Option<usize>, String)>,
    removed: &RemovedNames,
    current_sheet: Option<usize>,
    formula: &str,
) -> bool {
    if !brings_text(text_names, removed, current_sheet, formula) {
        return false;
    }
    let lower = formula.to_lowercase();
    if mentions_text_name(text_names, removed, current_sheet, &lower) {
        return true;
    }
    let mut stack: Vec<bool> = Vec::new();
    let mut word = String::new();
    let mut chars = formula.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                word.clear();
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '\'' {
                        if chars.peek() == Some(&'\'') {
                            chars.next();
                        } else {
                            closed = true;
                            break;
                        }
                    }
                }
                if !closed {
                    return true;
                }
            }
            '"' => {
                word.clear();
                let mut closed = false;
                let mut non_empty = false;
                while let Some(inner) = chars.next() {
                    if inner == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            non_empty = true;
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        non_empty = true;
                    }
                }
                if !closed || (non_empty && !stack.iter().any(|&is_num| is_num)) {
                    return true;
                }
            }
            '&' => {
                word.clear();
                if !stack.iter().any(|&is_num| is_num) {
                    return true;
                }
            }
            '(' => {
                let upper = word.to_uppercase();
                let in_num = stack.iter().any(|&is_num| is_num);
                if !in_num && is_text_function(&upper) {
                    return true;
                }
                stack.push(is_numeric_function(&upper));
                word.clear();
            }
            ')' => {
                word.clear();
                if stack.pop().is_none() {
                    return true;
                }
            }
            c if c.is_alphanumeric() || c == '_' || c == '.' => word.push(c),
            _ => word.clear(),
        }
    }
    !stack.is_empty()
}

/// Whether a formula holds text of its own: a quoted text that is not empty.
fn holds_text(formula: &str) -> bool {
    let mut inside = false;
    let mut chars = formula.chars().peekable();
    while let Some(c) = chars.next() {
        match (inside, c) {
            (false, '"') => {
                if chars.peek() == Some(&'"') {
                    chars.next();
                } else {
                    inside = true;
                }
            }
            (true, '"') if chars.peek() == Some(&'"') => return true,
            (true, '"') => inside = false,
            (true, _) => return true,
            _ => {}
        }
    }
    inside
}

/// Whether a formula reaches into another workbook: `[1]Sheet!A1`, `'[Book]Sheet'!A1` or
/// `[1]!Name`. A table's columns, as in `Costs[Amount]`, are written with brackets too,
/// but no sheet name and `!` follow their closing bracket.
fn names_other_workbook(formula: &str) -> bool {
    formula.match_indices(']').any(|(at, _)| {
        formula[at + 1..]
            .chars()
            .find(|c| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\'' | ' ' | '$')))
            == Some('!')
    })
}

fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    text.match_indices(name).any(|(at, found)| {
        !text[..at].chars().next_back().is_some_and(word)
            && !text[at + found.len()..].chars().next().is_some_and(word)
    })
}

/// Whether lowercased `text` mentions `name` as an unqualified identifier (not preceded by `!`).
fn mentions_unqualified(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    text.match_indices(name).any(|(at, found)| {
        let before = &text[..at];
        !before.chars().next_back().is_some_and(word)
            && !before.trim_end().ends_with('!')
            && !text[at + found.len()..].chars().next().is_some_and(word)
    })
}

/// Whether lowercased `formula` contains a sheet-qualified reference to `name` on
/// `sheet_name`, such as `sheet1!name` or `'sheet 1'!name`.
fn mentions_qualified(formula: &str, sheet_name: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let quoted = format!("'{}'", sheet_name.replace('\'', "''"));
    let check = |token: &str, allow_quote_before: bool| {
        formula.match_indices(token).any(|(at, found)| {
            let before_ok = match formula[..at].chars().next_back() {
                None => true,
                Some(c) if word(c) => false,
                Some('\'') if !allow_quote_before => false,
                Some(_) => true,
            };
            if !before_ok {
                return false;
            }
            let after = formula[at + found.len()..].trim_start();
            let Some(rest) = after.strip_prefix('!') else {
                return false;
            };
            let rest = rest.trim_start();
            let Some(tail) = rest.strip_prefix(name) else {
                return false;
            };
            !tail.chars().next().is_some_and(word)
        })
    };
    check(sheet_name, false) || check(&quoted, true)
}

fn number(node: Node<'_, '_>, name: &str) -> Result<Option<usize>, DriveError> {
    node.attribute(name)
        .map(|v| v.parse().map_err(|_| invalid()))
        .transpose()
}

fn real(node: Node<'_, '_>, name: &str) -> Result<Option<f64>, DriveError> {
    node.attribute(name)
        .map(|v| v.trim().parse::<f64>().map_err(|_| invalid()))
        .transpose()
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

/// A column switched off, or too narrow to show anything.
fn column_is_hidden(column: Node<'_, '_>) -> Result<bool, DriveError> {
    Ok(flag(column, "hidden")? == Some(true)
        || real(column, "width")?.is_some_and(|w| w < sheet::LEAST_WIDTH))
}

/// Whether a formatting or validation rule leads to anything that was removed.
fn rule_is_unsafe(removed: &RemovedNames, current_sheet: Option<usize>, rule: &El) -> bool {
    rule.attrs
        .iter()
        .any(|(_, key, value)| key == "val" && removed.formula_is_unsafe(current_sheet, value))
        || rule.children.iter().any(|part| match part {
            Item::Text(text) => removed.formula_is_unsafe(current_sheet, text),
            Item::El(part) => rule_is_unsafe(removed, current_sheet, part),
        })
}

impl Cleaner {
    fn workbook(&mut self, links: &mut Links, root: Node<'_, '_>) -> Result<El, DriveError> {
        let parts = Rc::clone(&self.parts);
        let theme = match links.first(Part::Theme) {
            Some(target) => {
                let doc = xml::parse(parts.load(&target)?)?;
                Theme::read(doc.root_element())
            }
            None => Theme::default(),
        };
        let styles_doc = links
            .first(Part::SheetStyles)
            .map(|target| xml::parse(parts.load(&target)?))
            .transpose()?;
        let styles = styles_doc.as_ref().map(|d| d.root_element());
        self.book.look = sheet::Look::read(styles, theme)?;
        if let Some(styles) = styles {
            self.book.used_numbers = sheet::Look::used_numbers(styles).into_iter().collect();
            if let Some(formats) = child(styles, NS_X, "cellXfs") {
                for (at, format) in formats
                    .children()
                    .filter(|c| is(*c, NS_X, "xf"))
                    .enumerate()
                {
                    if let Some(protection) = child(format, NS_X, "protection") {
                        if flag(protection, "hidden")? == Some(true) {
                            self.book.hidden_formulas.insert(at);
                        }
                    }
                }
            }
        }
        if let Some(target) = links.first(Part::Strings) {
            let strings = xml::parse(parts.load(&target)?)?;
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
                let text = self.single(links, entry, Inherited::default())?;
                self.book.strings.push(text);
            }
        }

        let mut dates = None;
        let mut sheets = Vec::new();
        let mut names = Vec::new();
        for part in root.children().filter(Node::is_element) {
            if ns(part).starts_with(NS_MS_OFFICE) {
                // Among others, the folder the workbook was last saved in.
                continue;
            }
            if ns(part) != NS_X {
                return Err(refuse(TemplateRefusal::Unknown));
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
                _ => return Err(refuse(TemplateRefusal::Unknown)),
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
                self.book
                    .removed
                    .kept_sheets
                    .insert(index, name.to_lowercase());
                kept.push((index, name, id));
            } else {
                self.book
                    .removed
                    .sheets_and_tables
                    .push(name.to_lowercase());
                // Its tables go with it, and so does every formula that names one.
                let target = rel.target.clone();
                if let Ok(sheet_links) = self.links(&target, Part::Sheet) {
                    for table in sheet_links.declared.values() {
                        if table.part != Some(Part::Table) {
                            continue;
                        }
                        if let Some(Ok(bytes)) = self.parts.get(&table.target) {
                            if let Ok(doc) = xml::parse(bytes) {
                                for key in ["name", "displayName"] {
                                    if let Some(n) = doc.root_element().attribute(key) {
                                        self.book.removed.sheets_and_tables.push(n.to_lowercase());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if kept.is_empty() {
            return Err(refuse(TemplateRefusal::NothingVisible));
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
            let lower = key.to_lowercase();
            if hidden {
                match sheet {
                    Some(s) => {
                        self.book
                            .removed
                            .local_names
                            .entry(s)
                            .or_default()
                            .insert(lower);
                    }
                    None => {
                        self.book.removed.workbook_names.insert(lower);
                    }
                }
            } else {
                if let Some(s) = sheet {
                    self.book
                        .removed
                        .live_local_names
                        .entry(s)
                        .or_default()
                        .insert(lower);
                }
                live.push((key, sheet, name.text().unwrap_or_default()));
            }
        }
        loop {
            let before = live.len();
            let removed = &mut self.book.removed;
            let mut dropped = Vec::new();
            live.retain(|(key, sheet, formula)| {
                let keep = !removed.formula_is_unsafe(*sheet, formula);
                if !keep {
                    dropped.push((*sheet, key.to_lowercase()));
                }
                keep
            });
            for (sheet, lower) in dropped {
                match sheet {
                    Some(s) => {
                        if let Some(names) = removed.live_local_names.get_mut(&s) {
                            names.remove(&lower);
                        }
                        removed.local_names.entry(s).or_default().insert(lower);
                    }
                    None => {
                        removed.workbook_names.insert(lower);
                    }
                }
            }
            if live.len() == before {
                break;
            }
        }

        // Names whose formula may bring text, directly or through another such name.
        loop {
            let before = self.book.text_names.len();
            for (key, sheet, formula) in &live {
                let entry = (*sheet, key.to_lowercase());
                if !self.book.text_names.contains(&entry)
                    && brings_text(&self.book.text_names, &self.book.removed, *sheet, formula)
                {
                    self.book.text_names.insert(entry);
                }
            }
            if self.book.text_names.len() == before {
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
        let mut kept_sheet_parts = Vec::new();
        for (at, (orig_index, name, id)) in kept.iter().enumerate() {
            self.book.current_sheet = Some(*orig_index);
            let new = self.relate(links, id, Part::Sheet)?;
            self.book.current_sheet = None;
            if let Some((_, part_name)) = links.out.last() {
                kept_sheet_parts.push((*orig_index, part_name.clone()));
            }
            let mut sheet = El::new(NS_X, "sheet")
                .attr("name", *name)
                .attr("sheetId", (at + 1).to_string());
            sheet.attrs.push((NS_R, String::from("id"), new));
            list.push(sheet);
        }
        book.push(list);
        // A name that may bring text stays only while what is kept still uses it: a cell
        // that shows it, a rule, or another name that stays.
        let mut sheet_formulas: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for (orig_index, part_name) in &kept_sheet_parts {
            if let Some(entry) = self.out.iter().find(|e| e.name == *part_name) {
                let doc = xml::parse(&entry.data)?;
                sheet_formulas.entry(*orig_index).or_default().extend(
                    doc.descendants()
                        .filter(|n| {
                            matches!(
                                n.tag_name().name(),
                                "f" | "formula" | "formula1" | "formula2"
                            )
                        })
                        .map(|n| n.text().unwrap_or_default().to_lowercase()),
                );
            }
        }
        let used_in_scope = |target_scope: Option<usize>,
                             target_key: &str,
                             caller_scope: Option<usize>,
                             lower_formula: &str,
                             removed: &RemovedNames|
         -> bool {
            match target_scope {
                None => {
                    let shadowed =
                        caller_scope.is_some_and(|s| removed.has_live_local(s, target_key));
                    !shadowed && mentions_unqualified(lower_formula, target_key)
                }
                Some(owner) => {
                    if caller_scope == Some(owner) {
                        mentions_unqualified(lower_formula, target_key)
                            || removed.kept_sheets.get(&owner).is_some_and(|sheet_name| {
                                mentions_qualified(lower_formula, sheet_name, target_key)
                            })
                    } else {
                        removed.kept_sheets.get(&owner).is_some_and(|sheet_name| {
                            mentions_qualified(lower_formula, sheet_name, target_key)
                        })
                    }
                }
            }
        };
        loop {
            let before = live.len();
            let snapshot: Vec<(Option<usize>, String, String)> = live
                .iter()
                .map(|(k, s, f)| (*s, k.to_lowercase(), f.to_lowercase()))
                .collect();
            let text_names = &self.book.text_names;
            let removed = &self.book.removed;
            live.retain(|(key, scope, _)| {
                let key = key.to_lowercase();
                if !text_names.contains(&(*scope, key.clone())) {
                    return true;
                }
                let used_by_sheet = sheet_formulas.iter().any(|(&sheet_idx, formulas)| {
                    formulas
                        .iter()
                        .any(|t| used_in_scope(*scope, &key, Some(sheet_idx), t, removed))
                });
                let used_by_name = snapshot.iter().any(|(other_scope, other_key, formula)| {
                    (*other_scope != *scope || *other_key != key)
                        && used_in_scope(*scope, &key, *other_scope, formula, removed)
                });
                used_by_sheet || used_by_name
            });
            if live.len() == before {
                break;
            }
        }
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
        // Some stored values were left out: Excel works every formula out again on open.
        book.push(El::new(NS_X, "calcPr").attr("fullCalcOnLoad", "1"));

        // The shared texts the remaining cells still use, and no others: each without the
        // runs its cell cannot show.
        if !self.book.string_order.is_empty() {
            let mut table = El::new(NS_X, "sst");
            for (old, hidden) in &self.book.string_order {
                let mut text = self.book.strings.get(*old).ok_or_else(invalid)?.clone();
                let mut at = 0;
                text.children.retain(|c| match c {
                    Item::El(run) if run.name == "r" => {
                        at += 1;
                        !hidden.get(at - 1).copied().unwrap_or(false)
                    }
                    _ => true,
                });
                table.push(text);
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

    /// What the sheet's layout hides: columns, rows by default, merges and rules.
    fn plan(&self, root: Node<'_, '_>) -> Result<SheetPlan, DriveError> {
        let mut plan = SheetPlan::default();
        for column in root
            .children()
            .filter(|c| is(*c, NS_X, "cols"))
            .flat_map(|cols| cols.children())
            .filter(Node::is_element)
        {
            let first = number(column, "min")?.ok_or_else(invalid)?;
            let last = number(column, "max")?.ok_or_else(invalid)?;
            if column_is_hidden(column)? {
                plan.hidden_columns.push(first..=last);
            } else {
                plan.shown_columns.push(first..=last);
            }
        }
        if let Some(defaults) = child(root, NS_X, "sheetFormatPr") {
            let tiny = |name: &str, least: f64| -> Result<bool, DriveError> {
                Ok(real(defaults, name)?.is_some_and(|v| v < least))
            };
            plan.default_column_hidden = tiny("defaultColWidth", sheet::LEAST_WIDTH)?
                || tiny("baseColWidth", sheet::LEAST_WIDTH)?;
            plan.default_row_hidden = flag(defaults, "zeroHeight")? == Some(true)
                || tiny("defaultRowHeight", sheet::LEAST_HEIGHT)?;
        }
        if let Some(merges) = child(root, NS_X, "mergeCells") {
            for merge in merges.children().filter(|c| is(*c, NS_X, "mergeCell")) {
                plan.merged
                    .extend(sheet::ranges(merge.attribute("ref").ok_or_else(invalid)?));
            }
        }
        let backgrounds: BTreeSet<usize> = root
            .descendants()
            .filter(|n| is(*n, NS_X, "c"))
            .filter_map(|c| c.attribute("s").and_then(|s| s.parse().ok()))
            .chain([0])
            .collect();
        let backgrounds: Vec<_> = backgrounds
            .into_iter()
            .map(|s| self.book.look.background(s))
            .collect();
        for rules in root
            .children()
            .filter(|c| is(*c, NS_X, "conditionalFormatting"))
        {
            let hides = rules
                .children()
                .filter(|r| is(*r, NS_X, "cfRule"))
                .any(|rule| self.book.look.rule_hides(rule, &backgrounds));
            if hides {
                plan.ruled
                    .extend(sheet::ranges(rules.attribute("sqref").unwrap_or_default()));
            }
        }
        Ok(plan)
    }

    fn worksheet(&mut self, links: &mut Links, root: Node<'_, '_>) -> Result<El, DriveError> {
        let plan = self.plan(root)?;
        self.book.shown.clear();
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
                    self.rows(links, part, &plan, &mut data)?;
                    sheet.push(data);
                }
                "conditionalFormatting" | "dataValidations" if ns(part) == NS_X => {
                    let mut rules = self.single(links, part, Inherited::default())?;
                    let removed = &self.book.removed;
                    let current_sheet = self.book.current_sheet;
                    rules.children.retain(|rule| {
                        matches!(rule, Item::El(r) if !rule_is_unsafe(removed, current_sheet, r))
                    });
                    if !rules.children.is_empty() {
                        sheet.push(rules);
                    }
                }
                _ => self.node(links, part, Inherited::default(), &mut sheet.children)?,
            }
        }
        Ok(sheet)
    }

    /// Rebuild a table of the sheet being cleaned. Its column names are shown in its
    /// header row: each must be the text of a header cell that was kept, or the file is
    /// refused. Filter values, descriptions, links to data and the formats of its parts
    /// are left out.
    fn table(&mut self, root: Node<'_, '_>) -> Result<El, DriveError> {
        let hidden = || refuse(TemplateRefusal::HiddenFormatting);
        for key in ["tableType", "connectionId"] {
            if root.attribute(key).is_some_and(|v| v != "worksheet") {
                return Err(refuse(TemplateRefusal::EmbeddedObject));
            }
        }
        let name = root.attribute("displayName").ok_or_else(invalid)?;
        let id = root.attribute("id").ok_or_else(invalid)?;
        let reference = root.attribute("ref").ok_or_else(invalid)?;
        let (start, _) = reference.split_once(':').ok_or_else(invalid)?;
        let (first_column, header_row) = cell_position(start).ok_or_else(invalid)?;
        if number(root, "headerRowCount")?.unwrap_or(1) != 1 {
            return Err(hidden());
        }
        let mut table = El::new(NS_X, "table")
            .attr("id", id)
            .attr("name", name)
            .attr("displayName", name)
            .attr("ref", reference);
        for key in ["totalsRowCount", "totalsRowShown"] {
            if let Some(value) = root.attribute(key) {
                table = table.attr(key, value);
            }
        }
        for part in root.children().filter(Node::is_element) {
            if ns(part) != NS_X {
                return Err(invalid());
            }
            match part.tag_name().name() {
                // The filter's choices are values from the cells, and may be hidden ones.
                "autoFilter" => {
                    let range = part.attribute("ref").ok_or_else(invalid)?;
                    table.push(El::new(NS_X, "autoFilter").attr("ref", range));
                }
                "sortState" | "extLst" => {}
                "tableColumns" => {
                    let mut columns = El::new(NS_X, "tableColumns");
                    let mut count = 0;
                    for (at, column) in part.children().filter(Node::is_element).enumerate() {
                        if !is(column, NS_X, "tableColumn") {
                            return Err(invalid());
                        }
                        let title = column.attribute("name").ok_or_else(invalid)?;
                        let shown = self
                            .book
                            .shown
                            .get(&(first_column + at, header_row))
                            .ok_or_else(hidden)?;
                        if shown != title && *shown != unescape_column(title) {
                            return Err(hidden());
                        }
                        let mut clean = El::new(NS_X, "tableColumn")
                            .attr("id", column.attribute("id").ok_or_else(invalid)?)
                            .attr("name", title);
                        if let Some(function) = column.attribute("totalsRowFunction") {
                            clean = clean.attr("totalsRowFunction", function);
                        }
                        for formula in column.children().filter(Node::is_element) {
                            let kind = formula.tag_name().name();
                            if !matches!(kind, "calculatedColumnFormula" | "totalsRowFormula") {
                                if kind == "xmlColumnPr" {
                                    return Err(refuse(TemplateRefusal::EmbeddedObject));
                                }
                                continue;
                            }
                            let text = formula.text().unwrap_or_default();
                            if self
                                .book
                                .removed
                                .formula_is_unsafe(self.book.current_sheet, text)
                            {
                                continue;
                            }
                            let mut f = El::new(NS_X, kind);
                            if let Some(array) = formula.attribute("array") {
                                f = f.attr("array", array);
                            }
                            f.children.push(Item::Text(text.to_owned()));
                            clean.push(f);
                        }
                        columns.push(clean);
                        count += 1;
                    }
                    table.push(columns.attr("count", count.to_string()));
                }
                "tableStyleInfo" => {
                    let mut style = El::new(NS_X, "tableStyleInfo");
                    // A style of the person's own is a name, and may hide what it formats.
                    if let Some(style_name) =
                        part.attribute("name").filter(|n| built_in_table_style(n))
                    {
                        style = style.attr("name", style_name);
                    }
                    for key in [
                        "showFirstColumn",
                        "showLastColumn",
                        "showRowStripes",
                        "showColumnStripes",
                    ] {
                        if let Some(value) = part.attribute(key) {
                            style = style.attr(key, value);
                        }
                    }
                    table.push(style);
                }
                _ => return Err(refuse(TemplateRefusal::Unknown)),
            }
        }
        Ok(table)
    }

    fn rows(
        &mut self,
        links: &mut Links,
        data: Node<'_, '_>,
        plan: &SheetPlan,
        out: &mut El,
    ) -> Result<(), DriveError> {
        let mut shared = BTreeMap::new();
        let mut row_number = 0;
        for row in data.children().filter(Node::is_element) {
            if !is(row, NS_X, "row") {
                return Err(invalid());
            }
            row_number = number(row, "r")?.unwrap_or(row_number + 1);
            let height = real(row, "ht")?;
            let own_height = flag(row, "customHeight")? == Some(true) && height.is_some();
            if flag(row, "hidden")? == Some(true)
                || height.is_some_and(|h| h < sheet::LEAST_HEIGHT)
                || (plan.default_row_hidden && !own_height)
            {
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
                let hidden_column = plan.hidden_columns.iter().any(|r| r.contains(&column))
                    || (plan.default_column_hidden
                        && !plan.shown_columns.iter().any(|r| r.contains(&column)));
                // A cell under a merge, other than its first, is covered.
                let covered = plan.merged.iter().any(|((c0, r0), (c1, r1))| {
                    (*c0..=*c1).contains(&column)
                        && (*r0..=*r1).contains(&row_number)
                        && (column, row_number) != (*c0, *r0)
                });
                if hidden_column || covered {
                    continue;
                }
                let ruled = sheet::within(&plan.ruled, column, row_number);
                if let Some(cell) = self.cell(links, cell, ruled, &mut shared)? {
                    let text = std::mem::take(&mut self.book.last_text);
                    self.book.shown.insert((column, row_number), text);
                    clean.push(cell);
                }
            }
            out.push(clean);
        }
        Ok(())
    }

    /// Rebuild a cell, or leave it out when Excel would not show its value. `ruled` is set
    /// when a rule of conditional formatting may hide the cell: it is kept only while it
    /// holds nothing, and its formula can bring no text of its own. `shared` holds the
    /// shared formulas whose first cell was kept, and whether that formula holds text.
    fn cell(
        &mut self,
        links: &mut Links,
        cell: Node<'_, '_>,
        ruled: bool,
        shared: &mut BTreeMap<usize, FormulaText>,
    ) -> Result<Option<El>, DriveError> {
        let format = number(cell, "s")?.unwrap_or(0);
        let kind = cell.attribute("t").unwrap_or("n");
        let value_node = child(cell, NS_X, "v");
        let mut hidden_runs = Vec::new();
        let (value, text) = match kind {
            "s" => {
                let old: usize = value_node
                    .and_then(|v| v.text())
                    .unwrap_or_default()
                    .trim()
                    .parse()
                    .map_err(|_| invalid())?;
                let shared_text = self.book.strings.get(old).ok_or_else(invalid)?;
                hidden_runs = self.book.look.hidden_runs(shared_text, format)?;
                (Value::Text, shared_text.text())
            }
            "str" => (
                Value::Text,
                value_node
                    .and_then(|v| v.text())
                    .unwrap_or_default()
                    .to_owned(),
            ),
            "inlineStr" => (
                Value::Text,
                cell.descendants()
                    .filter(|n| is(*n, NS_X, "t"))
                    .filter_map(|n| n.text())
                    .collect(),
            ),
            "b" | "e" => (Value::Other, String::new()),
            _ => (
                Value::Number,
                value_node
                    .and_then(|v| v.text())
                    .unwrap_or_default()
                    .to_owned(),
            ),
        };
        // A formula that brings no text of its own computes what it shows from other
        // cells. Where its value can't be seen, the formula stays and the stored value goes:
        // Excel works it out again.
        let formula_text = match child(cell, NS_X, "f") {
            None => None,
            Some(formula) => Some({
                let own = formula.text().unwrap_or_default();
                let eval = |expr: &str| FormulaText {
                    brings_text: brings_text(
                        &self.book.text_names,
                        &self.book.removed,
                        self.book.current_sheet,
                        expr,
                    ),
                    yields_text: formula_yields_text(
                        &self.book.text_names,
                        &self.book.removed,
                        self.book.current_sheet,
                        expr,
                    ),
                };
                match formula.attribute("t") {
                    None | Some("normal" | "array") => eval(own),
                    Some("shared") if !own.is_empty() => eval(own),
                    Some("shared") => {
                        let group = number(formula, "si")?.ok_or_else(invalid)?;
                        shared.get(&group).copied().unwrap_or(FormulaText {
                            brings_text: true,
                            yields_text: true,
                        })
                    }
                    Some(_) => FormulaText {
                        brings_text: true,
                        yields_text: true,
                    },
                }
            }),
        };
        let concealed = !text.is_empty()
            && (ruled
                || self.book.look.hides(format, value, &text)?
                || (!hidden_runs.is_empty() && hidden_runs.iter().all(|h| *h)));
        let without_value = match (concealed, formula_text) {
            (true, Some(f)) if !f.brings_text => true,
            (true, _) => return Ok(None),
            // A formula that brings text on a cell a rule or format may hide: reject
            // text-yielding formulas whenever the format hides text, and numeric-only
            // formulas (e.g. `SUMIF` with string criteria) only when uncached and the
            // format can hide numbers.
            (false, Some(f)) if f.brings_text => {
                if ruled
                    || (f.yields_text && self.book.look.hides(format, Value::Text, "")?)
                    || (!f.yields_text
                        && text.is_empty()
                        && self.book.look.hides(format, Value::Number, "")?)
                {
                    return Ok(None);
                }
                false
            }
            (false, _) => false,
        };
        let mut clean = El::new(NS_X, "c");
        self.attributes(links, cell, &mut clean)?;
        if without_value {
            clean.attrs.retain(|(_, key, _)| key != "t");
        }
        for part in cell.children().filter(Node::is_element) {
            if ns(part) != NS_X {
                return Err(invalid());
            }
            if without_value && matches!(part.tag_name().name(), "v" | "is") {
                continue;
            }
            match part.tag_name().name() {
                "f" => {
                    let text = part.text().unwrap_or_default();
                    let safe = !self.book.hidden_formulas.contains(&format)
                        && !self
                            .book
                            .removed
                            .formula_is_unsafe(self.book.current_sheet, text);
                    let keep = match part.attribute("t") {
                        None | Some("normal" | "array") => safe && !text.is_empty(),
                        Some("shared") => {
                            let group = number(part, "si")?.ok_or_else(invalid)?;
                            if safe && !text.is_empty() {
                                shared.insert(
                                    group,
                                    FormulaText {
                                        brings_text: brings_text(
                                            &self.book.text_names,
                                            &self.book.removed,
                                            self.book.current_sheet,
                                            text,
                                        ),
                                        yields_text: formula_yields_text(
                                            &self.book.text_names,
                                            &self.book.removed,
                                            self.book.current_sheet,
                                            text,
                                        ),
                                    },
                                );
                            }
                            safe && shared.contains_key(&group)
                        }
                        // A what-if table depends on cells by position.
                        Some(_) => false,
                    };
                    if keep {
                        self.node(links, part, Inherited::default(), &mut clean.children)?;
                    }
                }
                "v" if kind == "s" => {
                    let old: usize = part
                        .text()
                        .unwrap_or_default()
                        .trim()
                        .parse()
                        .map_err(|_| invalid())?;
                    let Book {
                        kept_strings,
                        string_order,
                        ..
                    } = &mut self.book;
                    let key = (old, hidden_runs.clone());
                    let new = *kept_strings.entry(key.clone()).or_insert_with(|| {
                        string_order.push(key);
                        string_order.len() - 1
                    });
                    let mut value = El::new(NS_X, "v");
                    value.children.push(Item::Text(new.to_string()));
                    clean.push(value);
                }
                "v" | "is" | "extLst" => {
                    self.node(links, part, Inherited::default(), &mut clean.children)?;
                }
                _ => return Err(refuse(TemplateRefusal::Unknown)),
            }
        }
        self.book.last_text = if without_value { String::new() } else { text };
        Ok(Some(clean))
    }
}
