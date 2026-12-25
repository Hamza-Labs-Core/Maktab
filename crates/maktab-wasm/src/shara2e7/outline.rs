//! Which shapes have an outline of their own in the opened file, and which only wear the one
//! of their style or layout.
//!
//! The engine tells the colour and the width of both alike. A new width for one of the second
//! kind makes it write a whole outline, with the colour of the theme as a fixed one. So the
//! page has to know them apart, and reads that from the file.

use roxmltree::{Document, Node, ParsingOptions};
use shara2e7_core::edit::{DeckSession, EditableSlide, ElementKind, SlideElement};
use std::collections::HashMap;
use std::io::{Cursor, Read};

/// As much of one part as the engine writes, and more than it needs.
const MAX_PART: u64 = 16 * 1024 * 1024;
/// Groups the engine opens lie less deep in each other.
const MAX_DEPTH: usize = 64;

type Outline = ([u8; 4], f32);

/// Where an object of the editor was when its deck was opened.
#[derive(Clone, Copy)]
struct Place {
    slide: usize,
    /// Its number on the slide, and how many there are.
    object: usize,
    count: usize,
    outline: Outline,
}

#[derive(Default)]
pub(crate) struct Outlines {
    /// The shapes of the file that have an outline, by their number in the editor.
    opened: HashMap<u64, Place>,
    /// For each slide of the file that was looked at: which of its objects have an outline
    /// of their own. Empty when that cannot be told.
    slides: HashMap<usize, Vec<bool>>,
}

fn outline_of(el: &SlideElement) -> Option<Outline> {
    match &el.kind {
        ElementKind::Shape { stroke, .. } => *stroke,
        _ => None,
    }
}

impl Outlines {
    /// Remember what `session` has right after it was opened from a PowerPoint file.
    pub fn of(session: &DeckSession) -> Self {
        let mut opened = HashMap::new();
        for slide in session.slides().iter().filter(|slide| slide.is_kept()) {
            let Some(from) = slide.opened else {
                continue;
            };
            let count = slide.elements.len();
            for (object, el) in slide.elements.iter().enumerate() {
                if let Some(outline) = outline_of(el) {
                    let place = Place {
                        slide: from,
                        object,
                        count,
                        outline,
                    };
                    opened.insert(el.id, place);
                }
            }
        }
        Self {
            opened,
            slides: HashMap::new(),
        }
    }

    /// `copy` was just made from `slide`.
    pub fn copied(&mut self, slide: &EditableSlide, copy: &EditableSlide) {
        for (old, new) in slide.elements.iter().zip(&copy.elements) {
            if let Some(place) = self.opened.get(&old.id).copied() {
                self.opened.insert(new.id, place);
            }
        }
    }

    /// `el`, a shape of the deck in `file`, has an outline of its own, so its width can change
    /// alone. When that cannot be told, it has none.
    pub fn is_own(&mut self, file: &[u8], el: &SlideElement) -> bool {
        let Some(now) = outline_of(el) else {
            return false;
        };
        // One that was made here, or changed here, is written whole.
        let Some(place) = self.opened.get(&el.id).filter(|was| was.outline == now) else {
            return true;
        };
        let own = self.slides.entry(place.slide).or_insert_with(|| {
            let own = own_outlines(file, place.slide).unwrap_or_default();
            // The objects of the file are not those of the editor.
            if own.len() == place.count {
                own
            } else {
                Vec::new()
            }
        });
        own.get(place.object).copied().unwrap_or(false)
    }
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

/// The objects of slide `slide` of `file`, in the order of the engine: which of them have an
/// outline of their own.
fn own_outlines(file: &[u8], slide: usize) -> Option<Vec<bool>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).ok()?;
    let mut part = |path: &str| {
        let mut text = String::new();
        let part = zip.by_name(path).ok()?;
        part.take(MAX_PART).read_to_string(&mut text).ok()?;
        Some(text)
    };
    let deck = part("ppt/presentation.xml")?;
    let links = part("ppt/_rels/presentation.xml.rels")?;
    let slide = part(&slide_path(&deck, &links, slide)?)?;
    let slide = parse(&slide)?;
    let tree = child(child(slide.root_element(), "cSld")?, "spTree")?;
    let mut own = Vec::new();
    each_object(tree, 0, &mut own);
    Some(own)
}

fn parse(xml: &str) -> Option<Document<'_>> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 100_000,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(xml, options).ok()
}

/// The part with slide number `slide`.
fn slide_path(deck: &str, links: &str, slide: usize) -> Option<String> {
    let deck = parse(deck)?;
    let list = child(deck.root_element(), "sldIdLst")?;
    let slide = list
        .children()
        .filter(|node| node.tag_name().name() == "sldId")
        .nth(slide)?;
    // It has a number too, which is not in a namespace.
    let link = slide
        .attributes()
        .find(|a| a.name() == "id" && a.namespace().is_some())?
        .value();
    let links = parse(links)?;
    let target = links
        .root_element()
        .children()
        .find(|node| node.attribute("Id") == Some(link))?
        .attribute("Target")?;
    Some(match target.strip_prefix('/') {
        Some(path) => path.to_owned(),
        None => format!("ppt/{target}"),
    })
}

/// Go through the objects of `tree`. A group is its members, unless it is hidden or empty.
fn each_object(tree: Node<'_, '_>, depth: usize, own: &mut Vec<bool>) {
    for node in tree.children().filter(Node::is_element) {
        match node.tag_name().name() {
            "nvGrpSpPr" | "grpSpPr" | "extLst" => {}
            "grpSp" if depth < MAX_DEPTH && !is_hidden(node) => {
                let before = own.len();
                each_object(node, depth + 1, own);
                if own.len() == before {
                    own.push(false);
                }
            }
            "sp" => {
                let line = child(node, "spPr").and_then(|look| child(look, "ln"));
                own.push(line.is_some());
            }
            _ => own.push(false),
        }
    }
}

fn is_hidden(group: Node<'_, '_>) -> bool {
    let name = child(group, "nvGrpSpPr").and_then(|own| child(own, "cNvPr"));
    let hidden = name.and_then(|name| name.attribute("hidden"));
    matches!(hidden, Some("1" | "true"))
}
