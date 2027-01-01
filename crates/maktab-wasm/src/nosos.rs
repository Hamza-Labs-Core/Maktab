//! The Nosos engine behind the `nosos` worker.
//!
//! A DOCX or ODT file is opened with `nosos-core`, laid out with the faces of the
//! installed font packs and rasterized with `nosos-render`. Nothing is embedded: the
//! engine crates are built without their bundled fonts, and layout only ever sees the
//! faces a verified pack registered.
//!
//! Text is addressed per body paragraph: a block index and UTF-8 bytes on extended
//! grapheme boundaries. A table cell, a header or a note is never edited as a body
//! offset. A document the engine cannot write back without loss opens in reading mode,
//! and an export returns the original bytes until something changed. A writer error is
//! reported as it is. A document is never flattened to get past it.
//!
//! Plain text keeps the deterministic single-block adapter. A blank DOCX is a real
//! engine session from its first keystroke.

use crate::adapter::TestAdapter;
use crate::dispatch::EngineSession;
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use maktab_protocol::web::frame::{
    marks, Caret, CaretRequest, CaretView, CellAt, Command, DocEdit, FormatPatch, MarkRun, Meta,
    Op, ParagraphFormat, Point, SpanChange, SpanEdit, TextEdit, Typed, Viewport, Window,
    MAX_CARET_TEXT_BYTES, MAX_LIST_LEVEL, MAX_TYPED_RUN_BYTES,
};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use nosos_core::edit::{
    list_kind, next_paragraph_format, typed_format, DocPos, DocRange, EditChange, EditSession,
    ParaFormatPatch, RunFormatPatch, MAX_INSERT_BYTES,
};
use nosos_core::{Block, Cell as TableCell, Document, DocumentLayout, Format, Paragraph};
use std::cell::{Cell, OnceCell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::AtomicBool;
use unicode_segmentation::UnicodeSegmentation;

mod caret;
mod merge;
use caret::{Drawn, Place};

/// The shell cuts a long text into parts of this size.
const _: () = assert!(maktab_protocol::web::frame::MAX_PARAGRAPH_BYTES == MAX_INSERT_BYTES);

/// Document pixels per point: pages are laid out in points and shown at 96 dpi.
const PX_PER_PT: f32 = 96.0 / 72.0;

/// Space between stacked pages, in document pixels.
const PAGE_GAP: i64 = 16;

/// Workspace colour around the pages. Opaque, so nothing shows through a frame.
const BACKDROP: [u8; 4] = [229, 231, 235, 255];

/// Marks the identifier of a table cell node, which is never a body block index.
const CELL_NODE: u64 = 1 << 62;

/// The pages of the document. After an edit the engine lays out again only what the
/// edit moved, and pages further down when they are needed.
struct Laid {
    /// Counts layouts, so that a picture of a page is known to be of this one.
    serial: u64,
    epoch: u32,
    layout: DocumentLayout,
}

/// What the document has over the layout.
#[derive(Clone, Copy, PartialEq)]
enum Changed {
    Nothing,
    /// The same blocks, once or many times, such as while typing.
    Blocks(EditChange),
    Anything,
}

/// An unfinished word of an input method, shown in the text and not a part of it.
struct Draft {
    changed: Changed,
    /// The state of the document without it.
    fingerprint: [u8; 32],
}

/// Most the kept page rasters may hold together. Two pages at twice the pixel ratio
/// fit; a larger raster is painted and not kept.
const MAX_RASTER_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// One page as it was last rasterized. Scrolling and repaints of an unchanged
/// document copy from it instead of rasterizing the page again.
struct Raster {
    page: usize,
    /// Bits of the render scale.
    scale: u32,
    serial: u64,
    size: (i64, i64),
    partial: bool,
    data: Vec<u8>,
}

struct Open {
    format: LocalFormat,
    session: EditSession,
    /// The file as it was opened, returned by an export until something changes.
    original: Vec<u8>,
    /// The [`shape`] of an OpenDocument text then.
    shape: u64,
    editable: bool,
    /// Why the document is only read, when its author or a signature is the reason.
    held: Option<PatchStatus>,
    /// The look chosen for the run that is being typed, as the desktop app keeps it.
    /// The engine joins typed text to one undo step only while its look stays the
    /// same, and typed text gets more of a look than was asked for, such as its author.
    typing: Option<(FormatPatch, Format)>,
    /// The look of the text typed next where Enter started a paragraph.
    next: Option<NextLook>,
    draft: Option<Draft>,
    /// By revision, where the edit made from there was and where the one that led there.
    left: HashMap<u64, Trace>,
    reached: HashMap<u64, Trace>,
    /// The revisions that paragraphs were set on the way to. Undo leads out of them.
    set: HashSet<u64>,
    /// The last thing done was to take an edit back or do one again, or one that the
    /// engine does in its own way: where it was.
    undone: Option<Trace>,
    /// The revision after the last edit made over a selection. A word that goes on right
    /// there is one step with it.
    over: Option<u64>,
    layout: RefCell<Option<Laid>>,
    changed: Cell<Changed>,
    layouts: Cell<u64>,
    /// The last page in view.
    shown: Cell<usize>,
    /// Rasters of the pages last in view, oldest first.
    rasters: RefCell<Vec<Raster>>,
    /// The merge fields of the headers and footers, once somebody asked for them.
    aside_fields: OnceCell<Vec<String>>,
}

/// One Nosos session: at most one open document.
pub struct NososAdapter {
    plain: TestAdapter,
    max_input_bytes: usize,
    max_export_bytes: usize,
    clock: fn() -> u64,
    rich: Option<Open>,
    /// Who the letter goes to. It is only kept here, and only until the letter is closed.
    recipients: Option<merge::List>,
}

fn is_rtl(ch: char) -> bool {
    matches!(ch as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

fn direction(rtl: bool) -> &'static str {
    if rtl {
        "rtl"
    } else {
        "ltr"
    }
}

fn paragraph_text(paragraph: &Paragraph) -> String {
    paragraph.runs.iter().map(|run| run.text.as_str()).collect()
}

/// The list level of a paragraph that is a list item. `0` is a DOCX list id that
/// switches a list off.
fn list_level(paragraph: &Paragraph) -> Option<u8> {
    let list = paragraph.format.list.as_ref();
    (!list.is_empty() && !list.bytes().all(|b| b == b'0'))
        .then_some(paragraph.format.level.min(usize::from(MAX_LIST_LEVEL)) as u8)
}

/// Whether the engine edits this text in a way of its own: marks for the shell.
fn own_way(run: &nosos_core::Run) -> u8 {
    let mut bits = 0;
    if run.format.object != 0 || run.format.change == Some(nosos_core::Change::Deletion) {
        bits |= marks::OBJECT;
    }
    if run.format.control != 0 {
        bits |= marks::FIELD;
    }
    bits
}

/// Whether an edit is in a paragraph with such text, so that the shell cannot know what
/// comes of it. `paragraph` gives the paragraphs the edit counts by.
fn in_own_way<'a>(command: &Command, paragraph: impl Fn(usize) -> Option<&'a Paragraph>) -> bool {
    let (from, to) = match command {
        Command::Text(edit) | Command::Type(Typed { edit, .. }) => (edit.block, edit.block),
        Command::Doc(DocEdit::Split { block, .. } | DocEdit::Erase { block, .. }) => {
            (*block, *block)
        }
        // The numbers and bullets at both ends change with it.
        Command::Span(SpanEdit {
            change: SpanChange::Shift(_) | SpanChange::Paragraph(_),
            ..
        }) => return true,
        Command::Span(edit) => (edit.from.0, edit.to.0),
        _ => return false,
    };
    let special = |p: &Paragraph| p.runs.iter().any(|run| own_way(run) != 0);
    // Neither end is known to be in the document yet.
    [from, to]
        .into_iter()
        .any(|block| paragraph(block as usize).is_some_and(special))
}

/// The paragraph's character formatting, stretch by stretch, with neighbours that
/// look the same joined. A list marker the reader drew is marked as one.
fn mark_runs(paragraph: &Paragraph) -> Vec<MarkRun> {
    let mut runs: Vec<MarkRun> = Vec::new();
    let mut end = 0usize;
    for run in &paragraph.runs {
        if run.text.is_empty() {
            continue;
        }
        end += run.text.len();
        let f = &run.format;
        // Complex script text, such as Arabic, has its own bold and italic.
        let complex = run.text.chars().any(is_rtl);
        let bold = if complex {
            f.cs_bold.unwrap_or(f.bold)
        } else {
            f.bold
        };
        let italic = if complex {
            f.cs_italic.unwrap_or(f.italic)
        } else {
            f.italic
        };
        let mut bits = own_way(run);
        if bold {
            bits |= marks::BOLD;
        }
        if italic {
            bits |= marks::ITALIC;
        }
        if f.underline {
            bits |= marks::UNDERLINE;
        }
        if f.generated_marker {
            bits |= marks::MARKER;
        }
        let end = end.min(u32::MAX as usize) as u32;
        match runs.last_mut() {
            Some(last) if last.marks == bits => last.end = end,
            _ => runs.push(MarkRun { end, marks: bits }),
        }
    }
    runs
}

/// The look of text typed at `offset`: the one the engine gives it there, with the
/// switches set for the next typed text on top. After Enter that is the look of the text
/// before it, `look`.
fn typing_format(
    paragraph: &Paragraph,
    offset: usize,
    patch: FormatPatch,
    look: Option<Format>,
) -> Format {
    let mut format = look.unwrap_or_else(|| typed_format(paragraph, offset));
    RunFormatPatch {
        bold: patch.bold,
        italic: patch.italic,
        underline: patch.underline,
        ..RunFormatPatch::default()
    }
    .apply_to(&mut format);
    format
}

/// The direction the letters of a paragraph give it, and nothing when none of them has one. It
/// is found as the engine finds it for the lines: in the text it lays out, without what is
/// hidden or floats beside it, and by the first strong character of Unicode, so that a mark
/// such as LRM counts like a letter.
fn letters_rtl(paragraph: &Paragraph) -> Option<bool> {
    let laid = |run: &&nosos_core::Run| {
        let floats = |picture: &nosos_core::Picture| picture.anchor.is_some();
        !run.format.hidden && !run.picture.as_ref().is_some_and(floats)
    };
    let runs = paragraph.runs.iter().filter(laid);
    let text: String = runs.map(|run| run.text.as_str()).collect();
    match unicode_bidi::get_base_direction(text.as_str()) {
        unicode_bidi::Direction::Ltr => Some(false),
        unicode_bidi::Direction::Rtl => Some(true),
        unicode_bidi::Direction::Mixed => None,
    }
}

/// The direction the pages of a block have: what a paragraph that says none is laid out by.
fn section_rtl(doc: &Document, block: usize) -> Option<bool> {
    let section = doc.sections.iter().find(|(end, _)| block < *end);
    section.map_or(doc.section.rtl, |(_, section)| section.rtl)
}

/// Where the direction of the pages is known from while text is edited.
#[derive(Clone, Copy)]
enum Pages {
    /// The text is the one of the pages.
    Own,
    /// The text is the one of a cell on pages with this direction, which it does not know.
    Around(Option<bool>),
}

impl Pages {
    fn rtl(self, doc: &Document, block: usize) -> Option<bool> {
        match self {
            Self::Own => section_rtl(doc, block),
            Self::Around(rtl) => rtl,
        }
    }
}

/// Whether a paragraph runs from right to left: what it says itself, or else its pages, or
/// else its letters. The engine lays it out the same way.
fn runs_rtl(paragraph: &Paragraph, section: Option<bool>) -> bool {
    let declared = paragraph.format.bidi.or(section);
    declared.unwrap_or_else(|| letters_rtl(paragraph) == Some(true))
}

/// Where the lines of a paragraph are drawn, by the way its text runs. In a file `left` is
/// where a paragraph starts that says it runs from right to left, and the left of the page
/// in any other.
fn alignment(paragraph: &Paragraph, section: Option<bool>) -> ParagraphFormat {
    let right = match &*paragraph.format.align {
        "center" => return ParagraphFormat::AlignCenter,
        "both" | "justify" | "distribute" => return ParagraphFormat::Justify,
        "end" => return ParagraphFormat::AlignEnd,
        "left" => paragraph.format.bidi == Some(true),
        "right" => paragraph.format.bidi != Some(true),
        "physical-left" => false,
        "physical-right" => true,
        _ => return ParagraphFormat::AlignStart,
    };
    if right == runs_rtl(paragraph, section) {
        ParagraphFormat::AlignStart
    } else {
        ParagraphFormat::AlignEnd
    }
}

/// What a paragraph is set to, as [`ParagraphFormat::bit`]s. `section` is the direction of
/// the pages it is on.
fn paragraph_bits(doc: &Document, paragraph: &Paragraph, section: Option<bool>) -> u16 {
    let format = &paragraph.format;
    let heading = match format.heading {
        0 => {
            // A title or a quote is no heading, and not plain text either.
            let id = &format.style_id;
            let plain = match &doc.styles {
                Some(styles) if !id.is_empty() => id == styles.plain() || styles.name(id).is_none(),
                _ => true,
            };
            plain.then_some(ParagraphFormat::Normal)
        }
        1 => Some(ParagraphFormat::Heading1),
        2 => Some(ParagraphFormat::Heading2),
        3 => Some(ParagraphFormat::Heading3),
        _ => None,
    };
    let direction = if runs_rtl(paragraph, section) {
        ParagraphFormat::Rtl
    } else {
        ParagraphFormat::Ltr
    };
    let list = match list_kind(doc, paragraph) {
        "" => ParagraphFormat::NoList,
        "bullet" => ParagraphFormat::Bullets,
        _ => ParagraphFormat::Numbers,
    };
    heading.map_or(0, ParagraphFormat::bit)
        | alignment(paragraph, section).bit()
        | direction.bit()
        | list.bit()
}

/// True when a caret may rest at byte `at`, by the segmentation layout shapes with.
fn is_stop(text: &str, at: usize) -> bool {
    at <= text.len()
        && text.is_char_boundary(at)
        && nosos_text::clamp_grapheme_boundary(text, at) == at
}

/// Characters a paragraph cannot carry: controls other than tab and line endings,
/// the page break marker and the two noncharacters XML forbids.
fn forbidden(ch: char) -> bool {
    (ch.is_control() && !matches!(ch, '\t' | '\n' | '\r')) || matches!(ch, '\u{FFFE}' | '\u{FFFF}')
}

/// Engine errors are fixed phrases. Only their class crosses the boundary, and
/// the engine's own table names it.
fn error_code(message: &str) -> WebErrorCode {
    match nosos_core::error_kind(message) {
        nosos_core::ErrorKind::Limit => WebErrorCode::Limit,
        _ => WebErrorCode::Unsupported,
    }
}

fn document_rtl(doc: &Document) -> bool {
    doc.section.rtl.unwrap_or_else(|| {
        doc.blocks.iter().any(|block| match block {
            Block::Paragraph(paragraph) => runs_rtl(paragraph, None),
            _ => false,
        })
    })
}

/// The widest page of the document, where text starts and ends on any of them, and the pixels
/// of the largest.
fn across(doc: &Document) -> [u32; 4] {
    let px = |points: f32| (points * PX_PER_PT).round().max(0.0) as u32;
    let whole = |points: f32| (points * PX_PER_PT).ceil().max(0.0) as u32;
    let (mut page, mut start, mut end, mut most) = (0, u32::MAX, 0, 0);
    let sections = doc.sections.iter().map(|(_, section)| section);
    for section in sections.chain([&doc.section]) {
        let [_, right, _, left] = section.margins;
        page = page.max(px(section.width));
        start = start.min(px(left));
        end = end.max(px(section.width - right));
        most = most.max(whole(section.width).saturating_mul(whole(section.height)));
    }
    [page, start.min(end), end, most]
}

/// Canonical state of the document: its blocks in order with their text and the
/// character formatting an edit can change. Local only, never logged.
///
/// A document can outlive its worker and be brought back by one from before paragraphs could
/// be set, or the other way round. Both have to find the same state after the same edits, so
/// this part never changes. With `set`, paragraphs were set on the way here: what they are set
/// to is a part of the state then. Only a worker that sets them gets that far.
fn fingerprint(format: LocalFormat, doc: &Document, set: bool) -> [u8; 32] {
    fn paragraph(bytes: &mut Vec<u8>, paragraph: &Paragraph) {
        bytes.extend_from_slice(&(paragraph.runs.len() as u64).to_le_bytes());
        for run in &paragraph.runs {
            bytes.extend_from_slice(&(run.text.len() as u64).to_le_bytes());
            bytes.extend_from_slice(run.text.as_bytes());
            let format = &run.format;
            bytes.push(
                u8::from(format.bold)
                    | (u8::from(format.italic) << 1)
                    | (u8::from(format.underline) << 2)
                    | (u8::from(format.strike) << 3)
                    | (u8::from(format.rtl) << 4),
            );
            bytes.extend_from_slice(&format.size.unwrap_or(0.0).to_bits().to_le_bytes());
            bytes.extend_from_slice(&(format.font.len() as u64).to_le_bytes());
            bytes.extend_from_slice(format.font.as_bytes());
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(format.as_str().as_bytes());
    bytes.extend_from_slice(&(doc.blocks.len() as u64).to_le_bytes());
    for block in &doc.blocks {
        match block {
            Block::Paragraph(p) => {
                bytes.push(1);
                paragraph(&mut bytes, p);
            }
            Block::Table(rows) => {
                bytes.push(2);
                bytes.extend_from_slice(&(rows.len() as u64).to_le_bytes());
                for row in rows {
                    bytes.extend_from_slice(&(row.len() as u64).to_le_bytes());
                    for cell in row {
                        bytes.extend_from_slice(&(cell.paragraphs.len() as u64).to_le_bytes());
                        for p in &cell.paragraphs {
                            paragraph(&mut bytes, p);
                        }
                    }
                }
            }
            Block::Break => bytes.push(3),
        }
    }
    if set {
        bytes.extend_from_slice(b"paragraphs");
        for (_, paragraph, _) in on_pages(doc) {
            let format = &paragraph.format;
            bytes.extend_from_slice(&[
                format.heading,
                format.bidi.map_or(2, u8::from),
                list_kind(doc, paragraph).len() as u8,
                format.level.min(usize::from(u8::MAX)) as u8,
            ]);
            // A title or a quote can look like plain text and is another style in the file.
            for name in [&format.align, &format.style_id] {
                bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
                bytes.extend_from_slice(name.as_bytes());
            }
        }
    }
    sha256(&bytes)
}

/// Node text within the per-node bound, cut between clusters. True when cut.
fn clip(mut text: String) -> (String, bool) {
    if text.len() <= MAX_NODE_TEXT_BYTES {
        return (text, false);
    }
    let cut = nosos_text::clamp_grapheme_boundary(&text, MAX_NODE_TEXT_BYTES);
    text.truncate(cut);
    (text, true)
}

/// The nodes of one block: a paragraph, or each cell of a table in reading order,
/// rows then columns. False, with `clipped` set, once the patch holds as many
/// nodes as it may.
fn push_block_nodes(
    doc: &Document,
    index: usize,
    upserts: &mut Vec<Node>,
    clipped: &mut bool,
) -> bool {
    let section = section_rtl(doc, index);
    let Some(block) = doc.blocks.get(index) else {
        return true;
    };
    match block {
        Block::Paragraph(paragraph) => {
            if upserts.len() == MAX_PATCH_NODES {
                *clipped = true;
                return false;
            }
            upserts.push(paragraph_node(
                index as u64,
                Role::Paragraph,
                &[&**paragraph],
                section,
                clipped,
            ));
        }
        Block::Table(rows) => {
            for (row, cells) in rows.iter().enumerate() {
                for (col, cell) in cells.iter().enumerate() {
                    if upserts.len() == MAX_PATCH_NODES {
                        *clipped = true;
                        return false;
                    }
                    upserts.push(cell_node((index, row, col), cell, section, clipped));
                }
            }
        }
        Block::Break => {}
    }
    true
}

fn cell_node(
    at: (usize, usize, usize),
    cell: &TableCell,
    section: Option<bool>,
    clipped: &mut bool,
) -> Node {
    let (block, row, col) = at;
    let id = CELL_NODE
        | ((block as u64 & 0xFFFF_FFFF) << 28)
        | ((row as u64 & 0x3FFF) << 14)
        | (col as u64 & 0x3FFF);
    let paragraphs: Vec<&Paragraph> = cell.paragraphs.iter().collect();
    paragraph_node(id, Role::Cell, &paragraphs, section, clipped)
}

fn paragraph_node(
    id: u64,
    role: Role,
    paragraphs: &[&Paragraph],
    section: Option<bool>,
    clipped: &mut bool,
) -> Node {
    let mut text = String::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&paragraph_text(paragraph));
    }
    let rtl = paragraphs.first().is_some_and(|paragraph| {
        // Of several that say nothing, the first with letters speaks for the cell.
        let letters = || {
            paragraphs
                .iter()
                .find_map(|paragraph| letters_rtl(paragraph))
        };
        let declared = paragraph.format.bidi.or(section);
        declared.or_else(letters).unwrap_or(false)
    });
    let (text, cut) = clip(text);
    *clipped |= cut;
    Node {
        id,
        role,
        rtl,
        text,
    }
}

/// Register every installed face with the text engine. Registration is keyed by
/// family, weight and style, so repeating it after another pack arrives is harmless.
fn register_fonts(fonts: &FontStore) {
    let registry = nosos_text::FontRegistry::default();
    for face in fonts.faces() {
        let _ = registry.register(
            face.family.name(),
            face.weight,
            face.italic,
            face.data(),
            face.index,
        );
    }
}

/// Copy the part of a page raster that falls inside the surface.
/// Keep a page raster for the next paint, dropping the oldest ones to stay inside
/// the budget. One that does not fit, or cannot be allocated, is simply not kept.
fn keep_raster(rasters: &mut Vec<Raster>, mut raster: Raster, pixels: &[u8]) {
    if pixels.len() > MAX_RASTER_CACHE_BYTES {
        return;
    }
    let mut held: usize = rasters.iter().map(|kept| kept.data.len()).sum();
    while held + pixels.len() > MAX_RASTER_CACHE_BYTES && !rasters.is_empty() {
        held -= rasters.remove(0).data.len();
    }
    if raster.data.try_reserve_exact(pixels.len()).is_ok() {
        raster.data.extend_from_slice(pixels);
        rasters.push(raster);
    }
}

fn blit(surface: &mut [u8], size: (i64, i64), page: &[u8], page_size: (i64, i64), at: (i64, i64)) {
    let (w, h) = size;
    let (pw, ph) = page_size;
    let (x0, y0) = at;
    let (left, right) = (x0.max(0), (x0 + pw).min(w));
    if left >= right {
        return;
    }
    for y in y0.max(0)..(y0 + ph).min(h) {
        let from = (((y - y0) * pw + (left - x0)) * 4) as usize;
        let to = ((y * w + left) * 4) as usize;
        let len = ((right - left) * 4) as usize;
        if let (Some(src), Some(dst)) = (page.get(from..from + len), surface.get_mut(to..to + len))
        {
            dst.copy_from_slice(src);
        }
    }
}

/// How far a page may be narrower than the view and still fill it, at 100%. A view is made for
/// the widest of the usual papers, and beside a narrower one the workspace would be a strip.
const PAPER_EDGE: f32 = 32.0;

/// Go on with the paper of a page up to the right edge of the surface, when only a strip is
/// left there.
fn fill_edge(
    surface: &mut [u8],
    size: (i64, i64),
    page_size: (i64, i64),
    at: (i64, i64),
    most: i64,
) {
    let (w, h) = size;
    let right = at.0 + page_size.0;
    if right <= 0 || right >= w || w - right > most {
        return;
    }
    for y in at.1.max(0)..(at.1 + page_size.1).min(h) {
        let (from, end) = (((y * w + right) * 4) as usize, ((y + 1) * w * 4) as usize);
        let Some(strip) = surface.get_mut(from..end) else {
            return;
        };
        // The paper is white and opaque. A picture at its edge ends there.
        strip.fill(u8::MAX);
    }
}

/// The look text takes in a paragraph that Enter started, as long as nothing else is done.
/// The paragraph itself has it nowhere: it has no text yet.
#[derive(Clone)]
struct NextLook {
    cell: Option<CellAt>,
    block: usize,
    offset: usize,
    look: Format,
}

impl NextLook {
    /// The look for a command that goes on right there.
    fn of(self, cell: Option<CellAt>, command: &Command) -> Option<Format> {
        let (block, offset) = match command {
            Command::Text(edit) | Command::Type(Typed { edit, .. }) if edit.start == edit.end => {
                (edit.block, edit.start)
            }
            Command::Doc(DocEdit::Split { block, offset }) => (*block, *offset),
            _ => return None,
        };
        let here = (self.cell, self.block, self.offset) == (cell, block as usize, offset as usize);
        here.then_some(self.look)
    }
}

/// How the text of the paragraph looks that Enter is about to start: like the text before it,
/// unless a style says what comes next. The desktop app keeps the same for its caret.
fn look_after(session: &EditSession, command: &Command, kept: Option<&Format>) -> Option<Format> {
    let Command::Doc(DocEdit::Split { block, offset }) = command else {
        return None;
    };
    let Some(Block::Paragraph(paragraph)) = session.document().blocks.get(*block as usize) else {
        return None;
    };
    let length: usize = paragraph.runs.iter().map(|run| run.text.len()).sum();
    let offset = *offset as usize;
    if offset < length
        || paragraph.format.heading > 0
        || session.next_style(&paragraph.format).is_some()
    {
        return None;
    }
    kept.cloned()
        .or_else(|| next_paragraph_format(paragraph, offset))
}

/// What an edit did, for the shell to describe again.
struct Did {
    /// The first block that changed, and how many there are now.
    from: usize,
    count: usize,
    /// The block the caret is in after it.
    focus: Option<usize>,
    /// Where the caret goes once it is taken back, and once it is done again.
    traces: Option<(Trace, Trace)>,
}

/// Where an edit was, for the caret after it is taken back or done again. The desktop
/// app keeps its cursor for every state in the same way.
#[derive(Clone, Copy)]
struct Trace {
    place: Place,
    /// Where what was selected begins. It ends at `place`.
    from: Option<Place>,
    /// Only the look changed, from this paragraph on to the one of `place`. A caret in
    /// between is at the change already and stays.
    look: Option<usize>,
    /// Bytes the number or bullet of the paragraph gets longer on the way here.
    longer: isize,
    /// The same for the first and the last paragraph of several that were changed.
    ends: Option<[(usize, isize); 2]>,
}

impl Trace {
    fn at(block: usize, byte: usize) -> Self {
        Self {
            place: Place {
                block,
                cell: None,
                byte,
                // Beside the letter before it, as after typing.
                side: if byte > 0 {
                    Affinity::Upstream
                } else {
                    Affinity::Downstream
                },
            },
            from: None,
            look: None,
            longer: 0,
            ends: None,
        }
    }

    fn look(from: usize, block: usize, byte: usize) -> Self {
        Self {
            look: Some(from),
            ..Self::at(block, byte)
        }
    }

    /// The same once the numbers and bullets are the ones of the whole document. `by` gives
    /// how much longer the one of a paragraph is than it was when this was made, and how long
    /// it was then. `back` is the way to before the edit, where nothing was counted yet.
    fn renumbered(mut self, back: bool, by: impl Fn(usize) -> (isize, isize)) -> Self {
        let (longer, mark) = by(self.place.block);
        if self.look.is_some() {
            self.longer += if back { -longer } else { longer };
            for (block, more) in self.ends.iter_mut().flatten() {
                *more += by(*block).0;
            }
        } else if !back && self.place.byte as isize >= mark {
            self.place.byte = self.place.byte.saturating_add_signed(longer);
        }
        self
    }

    /// The same in the text of a cell, whose paragraphs were counted as blocks.
    fn within(self, at: CellAt) -> Self {
        let place = Place {
            block: at.block as usize,
            cell: Some((at.row as usize, at.col as usize, self.place.block)),
            ..self.place
        };
        Self { place, ..self }
    }
}

/// The bytes of the number or bullet of a paragraph.
fn mark_of(session: &EditSession, block: usize) -> isize {
    match session.document().blocks.get(block) {
        Some(Block::Paragraph(paragraph)) => caret::mark_len(paragraph) as isize,
        _ => 0,
    }
}

/// A number or bullet: the row, column and paragraph it is in, all 0 outside a table, and how
/// it reads.
type Mark = (usize, usize, usize, String);

/// The numbers and bullets of every block, for telling which of them read differently after
/// an edit.
fn marks_of(doc: &Document) -> Vec<Vec<Mark>> {
    let mark = |paragraph: &Paragraph| -> Option<String> {
        let runs = paragraph.runs.iter();
        let marks = runs.filter(|run| run.format.generated_marker);
        let text: String = marks.map(|run| run.text.as_str()).collect();
        (!text.is_empty()).then_some(text)
    };
    let of = |block: &Block| {
        let mut marks = Vec::new();
        match block {
            Block::Paragraph(paragraph) => {
                marks.extend(mark(paragraph).map(|text| (0, 0, 0, text)));
            }
            Block::Table(rows) => {
                for (row, cells) in rows.iter().enumerate() {
                    for (col, cell) in cells.iter().enumerate() {
                        for (at, paragraph) in cell.paragraphs.iter().enumerate() {
                            marks.extend(mark(paragraph).map(|text| (row, col, at, text)));
                        }
                    }
                }
            }
            Block::Break => {}
        }
        marks
    };
    doc.blocks.iter().map(of).collect()
}

/// Whether an edit can change the numbers of a list, which goes on over the whole document.
/// Letters, and how they look, cannot.
fn renumbers(command: &Command) -> bool {
    match command {
        Command::Text(edit) => edit.text.contains(['\n', '\r']),
        Command::Type(_) | Command::Doc(DocEdit::Format { .. } | DocEdit::Erase { .. }) => false,
        Command::Span(edit) => !matches!(edit.change, SpanChange::Format(_)),
        _ => true,
    }
}

fn text_of(session: &EditSession, block: usize) -> Result<String, WebErrorCode> {
    match session.document().blocks.get(block) {
        Some(Block::Paragraph(paragraph)) => Ok(paragraph_text(paragraph)),
        // A table or a page break is not a paragraph.
        Some(_) => Err(WebErrorCode::Unsupported),
        None => Err(WebErrorCode::Conflict),
    }
}

/// Do one edit of the shell, in the document or in the text of one cell. Everything is
/// validated first: a refused edit leaves the text untouched, and the word that is being typed
/// goes on after it as the same undo step. `typing` is the look
/// chosen for the run that is being typed, `next` the one it has after Enter, and `pages`
/// tells the direction of the pages.
fn change(
    session: &mut EditSession,
    command: &Command,
    typing: &mut Option<(FormatPatch, Format)>,
    next: Option<Format>,
    pages: Pages,
) -> Result<Did, WebErrorCode> {
    match command {
        Command::Text(edit) => {
            let typed = Typed {
                edit: edit.clone(),
                join: false,
                format: FormatPatch::default(),
            };
            replace(session, &typed, is_typed(edit), typing, next)
        }
        Command::Type(typed) => replace(session, typed, is_run(&typed.edit), typing, next),
        Command::Doc(edit) => {
            *typing = None;
            restructure(session, *edit)
        }
        Command::Span(edit) => {
            *typing = None;
            change_span(session, edit, pages)
        }
        _ => Err(WebErrorCode::Unsupported),
    }
}

/// Replace a byte range of one paragraph.
/// `join` lets inserted letters join the undo step of the letter typed right before
/// them. Anything else is an undo step of its own. `format` is set on the inserted
/// text, over what it would inherit. `typed` is text that came letter by letter, and
/// `next` the look it has where Enter started the paragraph.
fn replace(
    session: &mut EditSession,
    Typed { edit, join, format }: &Typed,
    typed: bool,
    typing: &mut Option<(FormatPatch, Format)>,
    next: Option<Format>,
) -> Result<Did, WebErrorCode> {
    let (join, format) = (*join, *format);
    let chosen = typing.take().filter(|(patch, _)| join && *patch == format);
    let block = edit.block as usize;
    let text = text_of(session, block)?;
    let (start, end) = (edit.start as usize, edit.end as usize);
    if start > end || !is_stop(&text, start) || !is_stop(&text, end) {
        return Err(WebErrorCode::Conflict);
    }
    if edit.text.len() > MAX_INSERT_BYTES {
        return Err(WebErrorCode::Limit);
    }
    if edit.text.chars().any(forbidden) {
        return Err(WebErrorCode::Conflict);
    }
    let before = session.block_count();
    let explicit = match (chosen, session.document().blocks.get(block)) {
        (Some((_, look)), _) => Some(look),
        (None, Some(Block::Paragraph(paragraph))) if !format.is_empty() || next.is_some() => {
            Some(typing_format(paragraph, start, format, next))
        }
        _ => None,
    };
    let caret = if typed {
        if text.len() + edit.text.len() > MAX_INSERT_BYTES {
            return Err(WebErrorCode::Limit);
        }
        // When the document is full, none of it stays.
        session.begin_transaction();
        // Letters typed at the caret start a typing run, or continue the run when the
        // shell says so. Anything else stands alone.
        if !join {
            session.break_typing_coalesce();
        }
        // One after the other, as if each had come by itself: the engine joins letters only.
        let mut at = DocPos::new(block, start);
        for letter in edit.text.graphemes(true) {
            match session.insert_text(at, letter, explicit.as_ref(), true) {
                Ok(next) => at = next,
                Err(message) => {
                    session.rollback_transaction();
                    return Err(error_code(message));
                }
            }
        }
        session.commit_transaction();
        at
    } else {
        let range = DocRange::new(DocPos::new(block, start), DocPos::new(block, end));
        let caret = session
            .replace_selection(range, &edit.text, explicit.as_ref())
            .map_err(error_code)?;
        session.break_typing_coalesce();
        caret
    };
    if typed {
        *typing = explicit.map(|look| (format, look));
    }
    Ok(Did {
        from: block,
        count: session.block_count().saturating_sub(before) + 1,
        focus: Some(caret.block),
        traces: Some((Trace::at(block, end), Trace::at(caret.block, caret.offset))),
    })
}

/// Whether an edit makes new paragraphs of text. Where it ends in the last one, behind a
/// number or bullet it may have, only the engine knows.
fn makes_paragraphs(command: &Command) -> bool {
    matches!(
        command,
        Command::Span(SpanEdit {
            change: SpanChange::Replace(text) | SpanChange::More(text),
            ..
        }) if text.contains('\n')
    )
}

/// Whether an edit sets paragraphs.
fn sets_paragraphs(command: &Command) -> bool {
    matches!(
        command,
        Command::Span(SpanEdit {
            change: SpanChange::Paragraph(_),
            ..
        })
    )
}

/// Whether an edit is a further part of a long text.
fn is_more(command: &Command) -> bool {
    matches!(
        command,
        Command::Span(SpanEdit {
            change: SpanChange::More(_),
            ..
        })
    )
}

/// Whether an edit is letters that go on with the word typed right before them.
fn goes_on(command: &Command) -> bool {
    matches!(command, Command::Type(typed) if typed.join && is_run(&typed.edit))
}

/// Whether an edit is one character typed at the caret.
fn is_typed(edit: &TextEdit) -> bool {
    edit.start == edit.end
        && nosos_text::is_single_grapheme(&edit.text)
        && !edit.text.contains(['\n', '\r'])
}

/// Whether an edit is some letters typed at the caret, which waited for the engine together.
fn is_run(edit: &TextEdit) -> bool {
    edit.start == edit.end
        && (1..=MAX_TYPED_RUN_BYTES).contains(&edit.text.len())
        && !edit.text.contains(['\n', '\r'])
}

/// Change a stretch of text that can begin and end in different paragraphs, as one
/// undo step.
fn change_span(
    session: &mut EditSession,
    edit: &SpanEdit,
    pages: Pages,
) -> Result<Did, WebErrorCode> {
    let place = |(block, byte): (u32, u32)| {
        let text = text_of(session, block as usize)?;
        if is_stop(&text, byte as usize) {
            Ok(DocPos::new(block as usize, byte as usize))
        } else {
            Err(WebErrorCode::Conflict)
        }
    };
    let range = DocRange::new(place(edit.from)?, place(edit.to)?);
    let (from, to) = (edit.from.0 as usize, edit.to.0 as usize);
    let end = edit.to.1 as usize;
    let look = Trace::look(from, to, end);
    let did = match &edit.change {
        SpanChange::Replace(text) | SpanChange::More(text) => {
            if text.len() > MAX_INSERT_BYTES {
                return Err(WebErrorCode::Limit);
            }
            if text.chars().any(forbidden) {
                return Err(WebErrorCode::Conflict);
            }
            // The rule of the desktop app: text is not replaced across a table.
            let blocks = session.document().blocks.get(from..to).unwrap_or_default();
            if blocks.iter().any(|block| matches!(block, Block::Table(_))) {
                return Err(WebErrorCode::Unsupported);
            }
            let caret = if text.is_empty() {
                session.delete_range(range)
            } else {
                session.replace_selection(range, text, None)
            }
            .map_err(error_code)?;
            Did {
                from,
                count: caret.block.saturating_sub(from) + 1,
                focus: Some(caret.block),
                traces: Some((Trace::at(to, end), Trace::at(caret.block, caret.offset))),
            }
        }
        SpanChange::Format(patch) => {
            let patch = RunFormatPatch {
                bold: patch.bold,
                italic: patch.italic,
                underline: patch.underline,
                ..RunFormatPatch::default()
            };
            session
                .apply_run_format(range, &patch)
                .map_err(error_code)?;
            Did {
                from,
                count: to - from + 1,
                focus: Some(to),
                traces: Some((look, look)),
            }
        }
        SpanChange::Clear => {
            let before = mark_of(session, to);
            session.clear_formatting(range).map_err(error_code)?;
            let shorter = before - mark_of(session, to);
            Did {
                from,
                count: to - from + 1,
                focus: Some(to),
                traces: Some((
                    Trace {
                        longer: shorter,
                        ..look
                    },
                    Trace {
                        longer: -shorter,
                        ..look
                    },
                )),
            }
        }
        SpanChange::Shift(deeper) => shift_items(session, range, *deeper)?,
        SpanChange::Paragraph(format) => set_paragraphs(session, range, *format, pages)?,
    };
    session.break_typing_coalesce();
    Ok(did)
}

/// Put the list items of a stretch a level deeper or back, as one undo step. What is no
/// list item stays, and so does one that is as deep or as far back as it goes.
fn shift_items(
    session: &mut EditSession,
    range: DocRange,
    deeper: bool,
) -> Result<Did, WebErrorCode> {
    let (from, to) = (range.anchor.block, range.focus.block);
    let end = range.focus.offset;
    let before = [from, to].map(|block| (block, mark_of(session, block)));
    let last = last_meant(from, to, end, before[1].1 as usize);
    let mut lists = Vec::new();
    let mut items = Vec::new();
    let blocks = session.document().blocks.iter().enumerate();
    for (at, block) in blocks.take(last + 1).skip(from) {
        let Block::Paragraph(paragraph) = block else {
            continue;
        };
        let Some(now) = list_level(paragraph) else {
            continue;
        };
        let next = if deeper {
            (now + 1).min(MAX_LIST_LEVEL)
        } else {
            now.saturating_sub(1)
        };
        if next != now {
            items.push((at, next));
            if !lists.contains(&paragraph.format.list) {
                lists.push(paragraph.format.list.clone());
            }
        }
    }
    let mut result = Ok(());
    let same = items.chunk_by(|a, b| a.0 + 1 == b.0 && a.1 == b.1);
    session.begin_transaction();
    for (index, run) in same.enumerate() {
        let patch = ParaFormatPatch {
            level: Some(usize::from(run[0].1)),
            ..ParaFormatPatch::default()
        };
        result = session.apply_paragraph_format(run[0].0, run[run.len() - 1].0, &patch);
        if result.is_err() {
            break;
        }
        if index > 0 {
            session.join_steps();
        }
    }
    if result.is_err() {
        session.rollback_transaction();
    } else {
        session.commit_transaction();
    }
    result.map_err(error_code)?;
    Ok(beside_marks(session, before, end, &lists))
}

/// The last paragraph that is meant by a selection from one to another. One that ends at
/// `end`, before the text of its last paragraph, does not mean that one. `mark` is the
/// length of the number or bullet there.
fn last_meant(from: usize, to: usize, end: usize, mark: usize) -> usize {
    if to > from && end <= mark {
        to - 1
    } else {
        to
    }
}

/// What a change of whole paragraphs did, when the numbers and bullets at both ends may
/// have changed with it. `before` has how long they were, and `end` is where the
/// selection ended.
fn beside_marks(
    session: &EditSession,
    before: [(usize, isize); 2],
    end: usize,
    lists: &[std::sync::Arc<str>],
) -> Did {
    let [(from, _), (to, _)] = before;
    let ends = before.map(|(block, was)| (block, mark_of(session, block) - was));
    let look = Trace::look(from, to, end);
    let longer = ends[1].1;
    let (first, last) = renumbered(session.document(), lists, (from, to));
    Did {
        from: first,
        count: last - first + 1,
        focus: Some(to),
        traces: Some((
            Trace {
                longer: -longer,
                ..look
            },
            Trace {
                longer,
                ends: Some(ends),
                ..look
            },
        )),
    }
}

/// Set the paragraphs of a stretch, as one undo step. Nothing is left out without a word:
/// a stretch with a table in it is refused, and so is what the engine cannot record in a
/// document that keeps track of its changes.
fn set_paragraphs(
    session: &mut EditSession,
    range: DocRange,
    format: ParagraphFormat,
    pages: Pages,
) -> Result<Did, WebErrorCode> {
    let (from, to) = (range.anchor.block, range.focus.block);
    let end = range.focus.offset;
    let before = [from, to].map(|block| (block, mark_of(session, block)));
    let last = last_meant(from, to, end, before[1].1 as usize);
    let doc = session.document();
    let mut lists = Vec::new();
    // What to patch: the paragraph, its direction and its alignment.
    let mut patches: Vec<(usize, Option<bool>, Option<&'static str>)> = Vec::new();
    for (at, block) in doc.blocks.iter().enumerate().take(last + 1).skip(from) {
        let paragraph = match block {
            Block::Paragraph(paragraph) => paragraph,
            Block::Table(_) => return Err(WebErrorCode::Unsupported),
            Block::Break => continue,
        };
        lists.push(paragraph.format.list.clone());
        let section = pages.rtl(doc, at);
        let now = alignment(paragraph, section);
        // `left` and `right` mean sides of the page where no direction is declared.
        let side = |align, turned| match (align, turned) {
            (ParagraphFormat::AlignCenter, _) => "center",
            (ParagraphFormat::Justify, _) => "both",
            (ParagraphFormat::AlignEnd, false) => "right",
            (ParagraphFormat::AlignEnd, true) => "physical-left",
            (_, false) => "left",
            (_, true) => "physical-right",
        };
        match format {
            ParagraphFormat::AlignStart
            | ParagraphFormat::AlignCenter
            | ParagraphFormat::AlignEnd
            | ParagraphFormat::Justify
                if format != now =>
            {
                let turned = paragraph.format.bidi.is_none() && runs_rtl(paragraph, section);
                patches.push((at, None, Some(side(format, turned))));
            }
            ParagraphFormat::Ltr | ParagraphFormat::Rtl => {
                // Text at its start stays at its start when that is the other side.
                let sided = ["left", "right", "physical-left", "physical-right"]
                    .contains(&&*paragraph.format.align);
                let rtl = format == ParagraphFormat::Rtl;
                patches.push((at, Some(rtl), sided.then(|| side(now, false))));
            }
            _ => {}
        }
    }
    let style = match format {
        ParagraphFormat::Normal => Some(0),
        ParagraphFormat::Heading1 => Some(1),
        ParagraphFormat::Heading2 => Some(2),
        ParagraphFormat::Heading3 => Some(3),
        _ => None,
    };
    let list = match format {
        ParagraphFormat::Bullets => Some("bullet"),
        ParagraphFormat::Numbers => Some("decimal"),
        ParagraphFormat::NoList => Some(""),
        _ => None,
    };
    if doc.track_changes && (style.is_some() || list.is_some()) {
        return Err(WebErrorCode::Unsupported);
    }
    session
        .edit_together(|session| {
            if let Some(level) = style {
                let key = session.styles().heading(level);
                let all = DocRange::new(DocPos::new(from, 0), DocPos::new(last, 0));
                return session.apply_style(all, &key);
            }
            if let Some(kind) = list {
                return session.set_list(from, last, kind);
            }
            let same = patches.chunk_by(|a, b| a.0 + 1 == b.0 && (a.1, a.2) == (b.1, b.2));
            for run in same {
                let patch = ParaFormatPatch {
                    rtl: run[0].1,
                    align: run[0].2.map(Into::into),
                    ..ParaFormatPatch::default()
                };
                session.apply_paragraph_format(run[0].0, run[run.len() - 1].0, &patch)?;
            }
            Ok(())
        })
        .map_err(error_code)?;
    let blocks = session.document().blocks.get(from..=last);
    for block in blocks.unwrap_or_default() {
        if let Block::Paragraph(paragraph) = block {
            lists.push(paragraph.format.list.clone());
        }
    }
    lists.sort_unstable();
    lists.dedup();
    lists.retain(|list| !matches!(&**list, "" | "0"));
    Ok(beside_marks(session, before, end, &lists))
}

/// The first and the last block with an item of `lists`, and at least `range`. The engine
/// numbers a list again as a whole: every item of it may read differently after a change.
fn renumbered(
    doc: &Document,
    lists: &[std::sync::Arc<str>],
    range: (usize, usize),
) -> (usize, usize) {
    let holds = |p: &Paragraph| lists.contains(&p.format.list);
    let items = doc.blocks.iter().enumerate().filter_map(|(at, block)| {
        let item = match block {
            Block::Paragraph(p) => holds(p),
            // Items in a table count on from the ones around it.
            Block::Table(rows) => rows
                .iter()
                .flatten()
                .any(|cell| cell.paragraphs.iter().any(holds)),
            Block::Break => false,
        };
        item.then_some(at)
    });
    items.fold(range, |(low, high), at| (low.min(at), high.max(at)))
}

/// Split, join, format, undo or redo. Each one is a single undo step.
fn restructure(session: &mut EditSession, edit: DocEdit) -> Result<Did, WebErrorCode> {
    let stop = |text: &str, at: u32| is_stop(text, at as usize);
    let mut traces = None;
    let (from, count, focus) = match edit {
        DocEdit::Split { block, offset } => {
            let text = text_of(session, block as usize)?;
            if !stop(&text, offset) {
                return Err(WebErrorCode::Conflict);
            }
            let caret = session
                .split_paragraph(DocPos::new(block as usize, offset as usize))
                .map_err(error_code)?;
            traces = Some((
                Trace::at(block as usize, offset as usize),
                Trace::at(caret.block, caret.offset),
            ));
            (block as usize, 2, Some(caret.block))
        }
        DocEdit::MergePrevious { block } => {
            let block = block as usize;
            if block == 0 {
                return Err(WebErrorCode::Conflict);
            }
            // Beside a table there is nothing to join. That is no fault: the text stays.
            for block in [block - 1, block] {
                text_of(session, block).map_err(|_| WebErrorCode::Conflict)?;
            }
            let caret = session.merge_with_previous(block).map_err(error_code)?;
            traces = Some((Trace::at(block, 0), Trace::at(caret.block, caret.offset)));
            (caret.block, 1, Some(caret.block))
        }
        DocEdit::Format {
            block,
            start,
            end,
            patch,
        } => {
            let text = text_of(session, block as usize)?;
            if start > end || !stop(&text, start) || !stop(&text, end) || patch.is_empty() {
                return Err(WebErrorCode::Conflict);
            }
            let block = block as usize;
            let range = DocRange::new(
                DocPos::new(block, start as usize),
                DocPos::new(block, end as usize),
            );
            let patch = RunFormatPatch {
                bold: patch.bold,
                italic: patch.italic,
                underline: patch.underline,
                ..RunFormatPatch::default()
            };
            session
                .apply_run_format(range, &patch)
                .map_err(error_code)?;
            let look = Trace::look(block, block, end as usize);
            traces = Some((look, look));
            (block, 1, Some(block))
        }
        DocEdit::Erase { block, start, end } => {
            let text = text_of(session, block as usize)?;
            if start >= end || !stop(&text, start) || !stop(&text, end) {
                return Err(WebErrorCode::Conflict);
            }
            let block = block as usize;
            let range = DocRange::new(
                DocPos::new(block, start as usize),
                DocPos::new(block, end as usize),
            );
            let caret = session.delete_words(range).map_err(error_code)?;
            traces = Some((
                Trace::at(block, end as usize),
                Trace::at(caret.block, caret.offset),
            ));
            (block, 1, Some(block))
        }
        DocEdit::Undo => {
            if !session.undo() {
                // Nothing to take back. The operation is refused, not recorded.
                return Err(WebErrorCode::Conflict);
            }
            (0, 0, None)
        }
        DocEdit::Redo => {
            if !session.redo() {
                return Err(WebErrorCode::Conflict);
            }
            (0, 0, None)
        }
        DocEdit::AddRow { block } => {
            let block = block as usize;
            let (rows, last) = match session.document().blocks.get(block) {
                Some(Block::Table(rows)) => {
                    let row = rows.len().saturating_sub(1);
                    let col = rows.last().map_or(0, |row| row.len().saturating_sub(1));
                    let cell = rows.last().and_then(|row| row.last());
                    let paragraphs = cell.map_or(0, |cell| cell.paragraphs.len());
                    let last = (row as u32, col as u32, paragraphs.saturating_sub(1));
                    (rows.len(), last)
                }
                Some(_) => return Err(WebErrorCode::Unsupported),
                None => return Err(WebErrorCode::Conflict),
            };
            session
                .insert_rows(block, rows.saturating_sub(1), 1, true)
                .map_err(error_code)?;
            let cell = |row, col| CellAt {
                block: block as u32,
                row,
                col,
            };
            let (row, col, paragraph) = last;
            traces = Some((
                Trace::at(paragraph, usize::MAX).within(cell(row, col)),
                Trace::at(0, 0).within(cell(rows as u32, 0)),
            ));
            (block, 1, Some(block))
        }
        DocEdit::List { block, level } => {
            let index = block as usize;
            text_of(session, index)?;
            let (current, list) = match session.document().blocks.get(index) {
                Some(Block::Paragraph(paragraph)) => {
                    (list_level(paragraph), paragraph.format.list.clone())
                }
                _ => (None, "".into()),
            };
            // Only a list item changes: to another level, or out of its list.
            let patch = match (current, level) {
                (Some(_), None) => ParaFormatPatch {
                    list: Some("".into()),
                    level: Some(0),
                    ..ParaFormatPatch::default()
                },
                (Some(now), Some(level)) if now != level => ParaFormatPatch {
                    level: Some(usize::from(level)),
                    ..ParaFormatPatch::default()
                },
                _ => return Err(WebErrorCode::Conflict),
            };
            let before = mark_of(session, index);
            session
                .apply_paragraph_format(index, index, &patch)
                .map_err(error_code)?;
            let longer = mark_of(session, index) - before;
            let look = Trace::look(index, index, 0);
            traces = Some((
                Trace {
                    longer: -longer,
                    ..look
                },
                Trace { longer, ..look },
            ));
            let (first, last) = renumbered(session.document(), &[list], (index, index));
            (first, last - first + 1, Some(index))
        }
    };
    session.break_typing_coalesce();
    Ok(Did {
        from,
        count,
        focus,
        traces,
    })
}

/// Where a paragraph that is written into a file stands.
#[derive(Clone, Copy)]
enum Spot {
    /// A block of the pages, and the place in it when it is a table.
    Page(usize, Option<caret::InCell>),
    Footnote(usize),
    Endnote(usize),
    Comment(usize),
}

impl Spot {
    fn find(self, doc: &mut Document) -> Option<&mut Paragraph> {
        match self {
            Self::Page(block, cell) => match (doc.blocks.get_mut(block)?, cell) {
                (Block::Paragraph(paragraph), None) => Some(paragraph),
                (Block::Table(rows), Some((row, col, at))) => {
                    let cell = rows.get_mut(row)?.get_mut(col)?;
                    cell.paragraphs.get_mut(at)
                }
                _ => None,
            },
            Self::Footnote(at) => doc.footnotes.get_mut(at),
            Self::Endnote(at) => doc.endnotes.get_mut(at),
            Self::Comment(at) => doc.comments.get_mut(at),
        }
    }
}

/// The paragraphs of the pages and their tables, with the direction of their pages.
fn on_pages(doc: &Document) -> Vec<(Spot, &Paragraph, Option<bool>)> {
    let mut found = Vec::new();
    for (block, what) in doc.blocks.iter().enumerate() {
        let section = section_rtl(doc, block);
        match what {
            Block::Paragraph(paragraph) => {
                found.push((Spot::Page(block, None), &**paragraph, section));
            }
            Block::Table(rows) => {
                for (row, cells) in rows.iter().enumerate() {
                    for (col, cell) in cells.iter().enumerate() {
                        for (at, paragraph) in cell.paragraphs.iter().enumerate() {
                            let spot = Spot::Page(block, Some((row, col, at)));
                            found.push((spot, paragraph, section));
                        }
                    }
                }
            }
            Block::Break => {}
        }
    }
    found
}

/// What is written besides the text of the pages: notes and comments. A footnote is laid out
/// on the page that refers to it, and the others behind the last one.
fn beside_pages<'a>(
    doc: &'a Document,
    pages: &[(Spot, &'a Paragraph, Option<bool>)],
) -> Vec<(Spot, &'a Paragraph, Option<bool>)> {
    let last = doc.section.rtl;
    let mut cited = HashMap::new();
    if !doc.footnotes.is_empty() {
        for (_, paragraph, section) in pages {
            let notes = paragraph.runs.iter();
            for id in notes.filter_map(|run| run.format.note.as_deref()) {
                cited.entry(id).or_insert(*section);
            }
        }
    }
    let mut found = Vec::new();
    for (at, note) in doc.footnotes.iter().enumerate() {
        let id = note.format.note.as_deref();
        let section = id.and_then(|id| cited.get(id).copied()).unwrap_or(last);
        found.push((Spot::Footnote(at), note, section));
    }
    for (at, note) in doc.endnotes.iter().enumerate() {
        found.push((Spot::Endnote(at), note, last));
    }
    for (at, comment) in doc.comments.iter().enumerate() {
        found.push((Spot::Comment(at), comment, last));
    }
    found
}

/// What the engine compares before it changes only the words in the file an OpenDocument text
/// came in. Once one of these is another, it writes the whole text anew. Alignments it writes
/// alike are one here.
fn shape(doc: &Document) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    doc.blocks.len().hash(&mut hash);
    for (_, paragraph, _) in on_pages(doc) {
        let format = &paragraph.format;
        let align = match &*format.align {
            "physical-left" => 1,
            "physical-right" => 2,
            "left" | "start" => 3,
            "right" | "end" => 4,
            "center" => 5,
            "both" | "justify" => 6,
            _ => 0,
        };
        (&*format.list, format.level, format.heading).hash(&mut hash);
        (format.bidi, align).hash(&mut hash);
    }
    hash.finish()
}

/// The way each paragraph runs and the side its lines are on, as they are shown.
fn sides(
    pages: &[(Spot, &Paragraph, Option<bool>)],
    beside: &[(Spot, &Paragraph, Option<bool>)],
) -> Vec<(bool, ParagraphFormat)> {
    let all = pages.iter().chain(beside);
    all.map(|(_, paragraph, section)| {
        (
            runs_rtl(paragraph, *section),
            alignment(paragraph, *section),
        )
    })
    .collect()
}

/// Write an OpenDocument text that reads the way it is shown. A paragraph that says no
/// direction is laid out by its letters, but the engine writes one for every paragraph of a
/// text it writes anew: the one of the page. So it is said here, in a copy. The document stays
/// as its author left it, and so does a text whose file the engine keeps and only changes the
/// words of: it says nothing there either.
///
/// `opened` is the [`shape`] the text had in its file. With another one it is written anew for
/// certain, and only once. Otherwise only the file that was written tells, so a text with such
/// paragraphs is read once more, and written again if it does not read the same. That is not
/// only so when its text was written anew: a file without page styles gets some, and the pages
/// the engine puts there always say a direction.
fn write_odt(doc: &Document, opened: u64) -> nosos_core::Result<Vec<u8>> {
    let usual = doc.section.rtl == Some(true);
    let pages = on_pages(doc);
    let beside = beside_pages(doc, &pages);
    let silent =
        |(_, paragraph, _): &&(Spot, &Paragraph, Option<bool>)| paragraph.format.bidi.is_none();
    // Those that would be shown differently with the direction of the first page.
    let told: Vec<(Spot, bool)> = pages
        .iter()
        .chain(&beside)
        .filter(silent)
        .filter_map(|(spot, paragraph, section)| {
            let rtl = runs_rtl(paragraph, *section);
            // A side of the page here, and the start or the end of a line there.
            let sided = rtl && matches!(&*paragraph.format.align, "left" | "right");
            (rtl != usual || sided).then_some((*spot, rtl))
        })
        .collect();
    if told.is_empty() {
        return nosos_core::write::write_odt(doc);
    }
    if doc.odt_origin.is_some() && shape(doc) == opened {
        let bytes = nosos_core::write::write_odt(doc)?;
        let written = nosos_core::parse(&bytes)?;
        let again = on_pages(&written);
        if sides(&again, &beside_pages(&written, &again)) == sides(&pages, &beside) {
            return Ok(bytes);
        }
    }
    let mut copy = doc.clone();
    for (spot, rtl) in told {
        let Some(Paragraph { format, .. }) = spot.find(&mut copy) else {
            continue;
        };
        format.bidi = Some(rtl);
        if rtl {
            let side = match &*format.align {
                "left" => "physical-left",
                "right" => "physical-right",
                _ => continue,
            };
            format.align = side.into();
        }
    }
    nosos_core::write::write_odt(&copy)
}

impl Open {
    fn doc(&self) -> &Document {
        self.session.document()
    }

    /// The state of the document, without an unfinished word.
    fn fingerprint(&self) -> [u8; 32] {
        match &self.draft {
            Some(draft) => draft.fingerprint,
            None => {
                let set = self.set.contains(&self.session.revision());
                fingerprint(self.format, self.doc(), set)
            }
        }
    }

    /// The file as it would be saved now.
    fn saved(&self) -> nosos_core::Result<Vec<u8>> {
        let write = |doc: &Document| {
            if self.format == LocalFormat::Odt {
                write_odt(doc, self.shape)
            } else {
                nosos_core::write::write_docx(doc)
            }
        };
        if self.draft.is_none() {
            return write(self.doc());
        }
        // An unfinished word is not saved.
        let mut session = self.session.clone();
        session.rollback_transaction();
        write(session.document())
    }

    /// Text of body paragraph `block`. A table or a page break is not one.
    fn paragraph(&self, block: usize) -> Result<String, WebErrorCode> {
        text_of(&self.session, block)
    }

    /// Say what changed since the pages were laid out.
    fn mark(&self, change: Option<EditChange>) {
        self.changed.set(match (self.changed.get(), change) {
            (Changed::Nothing, Some(change)) => Changed::Blocks(change),
            // The same paragraph again, as while typing.
            (Changed::Blocks(old), Some(new)) if old == new && new.old_len == new.new_len => {
                Changed::Blocks(new)
            }
            _ => Changed::Anything,
        });
    }

    fn history(&mut self, back: bool) -> bool {
        self.drop_draft();
        let done = if back {
            self.session.undo()
        } else {
            self.session.redo()
        };
        if done {
            self.mark(self.session.last_change());
            self.turned(back);
        }
        done
    }

    /// An edit was taken back or done again.
    fn turned(&mut self, back: bool) {
        let traces = if back { &self.left } else { &self.reached };
        self.undone = traces.get(&self.session.revision()).copied();
    }

    /// Keep where an edit was, for as long as it can be taken back or done again.
    fn trace(&mut self, before: u64, traces: Option<(Trace, Trace)>) {
        self.undone = None;
        let now = self.session.revision();
        let Some((left, reached)) = traces.filter(|_| now != before) else {
            return;
        };
        self.left.insert(before, left);
        self.reached.insert(now, reached);
        let kept: HashSet<u64> = self.session.checkpoint_revisions().chain([now]).collect();
        self.left.retain(|revision, _| kept.contains(revision));
        self.reached.retain(|revision, _| kept.contains(revision));
    }

    /// An edit led here from `before`. It set paragraphs, or goes on where some were set.
    fn keep_set(&mut self, before: u64, command: &Command) {
        let now = self.session.revision();
        if now == before {
            return;
        }
        if sets_paragraphs(command) || self.set.contains(&before) {
            self.set.insert(now);
        }
        if !self.set.is_empty() {
            let kept: HashSet<u64> = self.session.checkpoint_revisions().chain([now]).collect();
            self.set.retain(|revision| kept.contains(revision));
        }
    }

    /// The next part of a long text, at the place where the part before it ended: only the
    /// engine knows how long the number or bullet of a new paragraph is.
    fn next_part(&self, command: &Command, cell: Option<CellAt>) -> Option<Command> {
        let Command::Span(SpanEdit {
            change: change @ SpanChange::More(_),
            ..
        }) = command
        else {
            return None;
        };
        let at = self.reached.get(&self.session.revision())?.place;
        // Behind the number or bullet, not in front of it.
        let at = self.fit(at).ok()?;
        if at.cell_at() != cell {
            return None;
        }
        let point = at.point();
        Some(Command::Span(SpanEdit {
            from: (point.block, point.byte),
            to: (point.block, point.byte),
            change: change.clone(),
        }))
    }

    /// Apply one edit and describe what it changed. A refused one leaves no trace, also in what
    /// is typed next: the shell does not keep it, so a worker that does the edits once more
    /// never sees it.
    fn change(&mut self, command: &Command) -> Result<Patch, WebErrorCode> {
        let before = (self.next.clone(), self.typing.clone(), self.over);
        let result = self.change_now(command);
        if result.is_err() {
            (self.next, self.typing, self.over) = before;
        }
        result
    }

    fn change_now(&mut self, command: &Command) -> Result<Patch, WebErrorCode> {
        self.drop_draft();
        if let Command::Over(selection, command) = command {
            let (before, cell) = (
                self.session.revision(),
                match command.as_ref() {
                    Command::Within(cell, _) => Some(*cell),
                    _ => None,
                },
            );
            let patch = self.change(command)?;
            self.selected(before, cell, *selection);
            let now = self.session.revision();
            self.over = (now != before).then_some(now);
            return Ok(patch);
        }
        if let Command::Within(cell, command) = command {
            return self.change_cell(*cell, command);
        }
        let part = self.next_part(command, None);
        let command = part.as_ref().unwrap_or(command);
        let told = in_own_way(command, |block| match self.doc().blocks.get(block) {
            Some(Block::Paragraph(paragraph)) => Some(&**paragraph),
            _ => None,
        }) || makes_paragraphs(command);
        let (before, revision) = (self.session.block_count(), self.session.revision());
        let kept = self.next.take().and_then(|next| next.of(None, command));
        let next = look_after(&self.session, command, kept.as_ref());
        let goes_on = self.over.take() == Some(revision) && goes_on(command);
        let marks_before = renumbers(command).then(|| marks_of(self.doc()));
        let (session, typing) = (&mut self.session, &mut self.typing);
        let did = change(session, command, typing, kept, Pages::Own);
        if did.is_err() && is_more(command) {
            // The parts before it are in: the caret goes to their end.
            self.undone = self.reached.get(&revision).copied();
        }
        let Did {
            from,
            count,
            focus,
            traces,
        } = did?;
        self.next = next.zip(traces).map(|(look, (_, reached))| NextLook {
            cell: None,
            block: reached.place.block,
            offset: reached.place.byte,
            look,
        });
        self.mark(self.session.last_change());
        // The letters behind the one that took the place of a selection are a step of their
        // own to the engine. When it went on by itself, or kept no step, there is none.
        let apart = |session: &EditSession| session.checkpoint_revisions().last() == Some(revision);
        if is_more(command) || (goes_on && apart(&self.session)) {
            self.session.join_steps();
        }
        match command {
            Command::Doc(DocEdit::Undo) => self.turned(true),
            Command::Doc(DocEdit::Redo) => self.turned(false),
            _ => {
                self.trace(revision, traces);
                self.keep_set(revision, command);
            }
        }
        if told {
            self.undone = traces.map(|(_, reached)| reached);
        }

        let doc = self.doc();
        let after = doc.blocks.len();
        let mut clipped = false;
        let mut upserts: Vec<Node> = Vec::new();
        // With as many blocks as before, those whose number reads differently now are
        // described too. Otherwise the shell describes the document again.
        let marks = marks_before
            .filter(|_| after == before)
            .map(|old| (old, marks_of(doc)));
        let renumbered = |at: usize| {
            let marks = marks.as_ref();
            marks.is_some_and(|(old, new)| old.get(at) != new.get(at))
        };
        let range = from..from.saturating_add(count);
        for index in 0..after {
            if (range.contains(&index) || renumbered(index))
                && !push_block_nodes(doc, index, &mut upserts, &mut clipped)
            {
                break;
            }
        }
        // Blocks past the new end no longer exist. Everything between moved, so the
        // shell describes the document again.
        let removed: Vec<u64> = (after..before)
            .take(MAX_PATCH_NODES)
            .map(|index| index as u64)
            .collect();
        let moved = after != before
            || matches!(
                command,
                // The cells of a new row stand before what comes after the table.
                Command::Doc(DocEdit::Undo | DocEdit::Redo | DocEdit::AddRow { .. })
            )
            || count > MAX_PATCH_NODES;
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: self.fingerprint(),
            upserts,
            removed,
            focus: focus.map(|block| block as u64),
            status: if clipped || moved {
                PatchStatus::Partial
            } else {
                PatchStatus::Complete
            },
        })
    }

    /// Apply one edit to the text of a cell. The engine gives the paragraphs of a cell as
    /// if they were a document, so what works on the page works there too.
    fn change_cell(&mut self, at: CellAt, command: &Command) -> Result<Patch, WebErrorCode> {
        let (block, row, col) = (at.block as usize, at.row as usize, at.col as usize);
        let part = self.next_part(command, Some(at));
        let command = part.as_ref().unwrap_or(command);
        let sets = sets_paragraphs(command);
        if sets && self.doc().track_changes {
            // The engine does not record it in a cell.
            return Err(WebErrorCode::Unsupported);
        }
        if let Command::Doc(DocEdit::MergePrevious { block: paragraph }) = command {
            let before = (paragraph.checked_sub(1)).ok_or(WebErrorCode::Conflict)? as usize;
            if !self
                .session
                .joins_in_cell((block, Some((row, col, before))))
            {
                return Err(WebErrorCode::Conflict);
            }
        }
        let told = match self.doc().blocks.get(block) {
            Some(Block::Table(rows)) => {
                let cell = rows.get(row).and_then(|row| row.get(col));
                in_own_way(command, |at| cell.and_then(|cell| cell.paragraphs.get(at)))
            }
            _ => false,
        } || makes_paragraphs(command);
        let mut failed = None;
        let revision = self.session.revision();
        let mut typing = self.typing.take();
        let kept = self.next.take().and_then(|next| next.of(Some(at), command));
        let mut next = None;
        let section = section_rtl(self.doc(), block);
        let marks_before = renumbers(command).then(|| marks_of(self.doc()));
        // How long the numbers and bullets of the cell are while it is edited by itself.
        let mut alone: Vec<isize> = Vec::new();
        let did = self.session.edit_cell(block, (row, col), |cell| {
            next = look_after(cell, command, kept.as_ref());
            let did = change(cell, command, &mut typing, kept, Pages::Around(section));
            alone.extend((0..cell.block_count()).map(|at| mark_of(cell, at)));
            did.map_err(|code| {
                failed = Some(code);
                "refused"
            })
        });
        if failed.is_some() && is_more(command) {
            self.undone = self.reached.get(&revision).copied();
        }
        let did = match (did, failed) {
            (_, Some(code)) => return Err(code),
            (Err(message), _) => return Err(error_code(message)),
            (Ok(did), _) => did,
        };
        // By itself a cell is numbered from its own start. Only now the numbers go on from the
        // text before it, and `1.` can be `10.`.
        let by = |at: usize| {
            let was = alone.get(at).copied().unwrap_or_default();
            let paragraph = caret::paragraph_at(self.doc(), block, Some((row, col, at)));
            let now = paragraph.map_or(was, |paragraph| caret::mark_len(paragraph) as isize);
            (now - was, was)
        };
        let traces = did
            .traces
            .map(|(left, reached)| (left.renumbered(true, by), reached.renumbered(false, by)));
        self.typing = typing;
        self.mark(self.session.last_change());
        // Every edit of a cell is a step of its own. Those of a typed run are one.
        if goes_on(command) || is_more(command) {
            self.session.join_steps();
        }
        self.next = next.zip(traces).map(|(look, (_, reached))| NextLook {
            cell: Some(at),
            block: reached.place.block,
            offset: reached.place.byte,
            look,
        });
        let traces = traces.map(|(left, reached)| (left.within(at), reached.within(at)));
        self.trace(revision, traces);
        self.keep_set(revision, command);
        if told {
            self.undone = traces.map(|(_, reached)| reached);
        }

        let doc = self.doc();
        // The numbers of a list go on over the whole document: in this table, around it and
        // in other tables. What reads differently now is described with the cell.
        let marks = marks_before.map(|old| (old, marks_of(doc)));
        let renumbered = |at: usize| {
            let marks = marks.as_ref();
            marks.is_some_and(|(old, new)| old.get(at) != new.get(at))
        };
        let whole = sets
            || renumbered(block)
            || matches!(command, Command::Doc(edit) if !matches!(edit, DocEdit::Erase { .. }));
        let mut clipped = false;
        let mut upserts = Vec::new();
        for (index, what) in doc.blocks.iter().enumerate() {
            let cell = match what {
                Block::Table(rows) if index == block && !whole => {
                    rows.get(row).and_then(|row| row.get(col))
                }
                _ => None,
            };
            if let Some(cell) = cell {
                if upserts.len() == MAX_PATCH_NODES {
                    clipped = true;
                    break;
                }
                upserts.push(cell_node((index, row, col), cell, section, &mut clipped));
            } else if (index == block || renumbered(index))
                && !push_block_nodes(doc, index, &mut upserts, &mut clipped)
            {
                break;
            }
        }
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: self.fingerprint(),
            upserts,
            removed: Vec::new(),
            focus: did.focus.map(|block| block as u64),
            status: if clipped {
                PatchStatus::Partial
            } else {
                PatchStatus::Complete
            },
        })
    }

    /// Show the unfinished word of an input method in place of a selection, underlined
    /// and in the look typed text would have there. Gives the place of its caret.
    fn draft(
        &mut self,
        anchor: Place,
        focus: Place,
        text: &str,
        caret: usize,
    ) -> Result<Place, WebErrorCode> {
        self.drop_draft();
        let (from, to) = if anchor.key() <= focus.key() {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        if text.is_empty() && from.key() == to.key() {
            return Ok(focus);
        }
        if text.contains(['\n', '\r']) || text.chars().any(forbidden) {
            return Err(WebErrorCode::Conflict);
        }
        let draft = Draft {
            changed: Changed::Anything,
            fingerprint: self.fingerprint(),
        };
        let shown = self.changed.replace(Changed::Nothing);
        self.session.begin_transaction();
        let result = self.show_draft(&from, &to, text);
        let changed = self.changed.get();
        if shown != Changed::Nothing && shown != changed {
            self.changed.set(Changed::Anything);
        }
        self.draft = Some(Draft {
            // What was put in and taken out is the same paragraph.
            changed: match changed {
                Changed::Blocks(change) if change.old_len == change.new_len => changed,
                _ => Changed::Anything,
            },
            ..draft
        });
        if let Err(message) = result {
            self.drop_draft();
            return Err(error_code(message));
        }
        Ok(Place {
            byte: from.byte + caret,
            side: Affinity::Upstream,
            ..from
        })
    }

    fn show_draft(&mut self, from: &Place, to: &Place, text: &str) -> nosos_core::Result<()> {
        let at = |place: &Place| {
            let block = place.cell.map_or(place.block, |cell| cell.2);
            DocPos::new(block, place.byte)
        };
        let (start, end) = (at(from), at(to));
        let next = self.next.as_ref().filter(|next| {
            start == end
                && (next.cell, next.block, next.offset)
                    == (from.cell_at(), start.block, start.offset)
        });
        let look = next.map(|next| next.look.clone());
        let show = |session: &mut EditSession| {
            let range = DocRange::new(start, end);
            if text.is_empty() {
                session.delete_range(range)?;
                return Ok(());
            }
            let after = session.replace_selection(range, text, look.as_ref())?;
            let line = RunFormatPatch {
                underline: Some(true),
                ..RunFormatPatch::default()
            };
            session.apply_run_format(DocRange::new(start, after), &line)
        };
        match from.cell {
            Some((row, col, _)) => {
                self.session.edit_cell(from.block, (row, col), show)?;
                self.mark(self.session.last_change());
            }
            None => {
                show(&mut self.session)?;
                let one = start.block == end.block;
                self.mark(self.session.last_change().filter(|_| one));
            }
        }
        Ok(())
    }

    /// Take the unfinished word out again.
    fn drop_draft(&mut self) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        self.session.rollback_transaction();
        self.mark(match draft.changed {
            Changed::Blocks(change) => Some(change),
            _ => None,
        });
    }

    fn meta(&self) -> Meta {
        Meta {
            format: self.format,
            blocks: self.session.block_count().min(u32::MAX as usize) as u32,
            editable: self.editable,
            rtl: document_rtl(self.doc()),
            across: across(self.doc()),
            fingerprint: self.fingerprint(),
        }
    }

    /// The layout of the document as it is now, with the current faces. After an edit it
    /// goes as far as the pages in view. See [`Open::laid_to`] for more.
    fn laid(&self, fonts: &FontStore, clock: fn() -> u64) -> Result<Ref<'_, Laid>, WebErrorCode> {
        let epoch = fonts.epoch();
        let changed = self.changed.get();
        let old = self.layout.borrow().as_ref().map(|laid| laid.epoch);
        if old != Some(epoch) || changed != Changed::Nothing {
            let started = clock();
            let laid = self.layout.borrow_mut().take();
            let result = match laid.filter(|laid| laid.epoch == epoch) {
                Some(mut laid) => {
                    let change = match changed {
                        Changed::Blocks(change) => Some(change),
                        _ => None,
                    };
                    let shown = self.shown.get();
                    let done = laid.layout.apply_edit(self.doc(), change, shown);
                    done.map(|()| laid.layout)
                }
                None => {
                    register_fonts(fonts);
                    // Reading mode has no source positions to edit by.
                    DocumentLayout::new(self.doc(), self.editable).and_then(|mut layout| {
                        layout.ensure_all(self.doc())?;
                        Ok(layout)
                    })
                }
            };
            let bucket = duration_bucket(clock().saturating_sub(started));
            let rtl = direction(document_rtl(self.doc()));
            match result {
                Ok(layout) => {
                    tracing::info!(
                        name: "nosos.layout",
                        engine = "nosos",
                        op_kind = "layout",
                        direction = rtl,
                        duration_bucket = bucket,
                        outcome = "ok",
                        "document laid out"
                    );
                    self.changed.set(Changed::Nothing);
                    let serial = self.layouts.get() + 1;
                    self.layouts.set(serial);
                    *self.layout.borrow_mut() = Some(Laid {
                        serial,
                        epoch,
                        layout,
                    });
                }
                Err(message) => {
                    let code = error_code(message);
                    tracing::warn!(
                        name: "nosos.layout",
                        engine = "nosos",
                        op_kind = "layout",
                        direction = rtl,
                        duration_bucket = bucket,
                        outcome = "failed",
                        code = code.as_str(),
                        "layout failed"
                    );
                    return Err(code);
                }
            }
        }
        Ref::filter_map(self.layout.borrow(), Option::as_ref).map_err(|_| WebErrorCode::Conflict)
    }

    /// Lay out more of the document than the pages in view.
    fn laid_to(
        &self,
        fonts: &FontStore,
        clock: fn() -> u64,
        more: impl FnOnce(&mut DocumentLayout, &Document) -> nosos_core::Result<()>,
    ) -> Result<(), WebErrorCode> {
        drop(self.laid(fonts, clock)?);
        let mut laid = self.layout.borrow_mut();
        let laid = laid.as_mut().ok_or(WebErrorCode::Conflict)?;
        if laid.layout.is_finished() {
            return Ok(());
        }
        more(&mut laid.layout, self.doc()).map_err(error_code)
    }
}

impl NososAdapter {
    /// `clock` gives milliseconds for coarse duration buckets only.
    pub fn new(clock: fn() -> u64) -> Self {
        let limits = Limits::for_engine(WebEngine::Nosos);
        Self {
            plain: TestAdapter::new(WebEngine::Nosos),
            max_input_bytes: limits.max_input_bytes as usize,
            max_export_bytes: limits.max_export_bytes,
            clock,
            rich: None,
            recipients: None,
        }
    }

    /// Canonical state fingerprint of the open document.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        match &self.rich {
            Some(open) => Some(open.fingerprint()),
            None => self.plain.fingerprint(),
        }
    }

    /// The open DOCX or ODT document, for the tests.
    #[doc(hidden)]
    pub fn document(&self) -> Option<&Document> {
        self.rich.as_ref().map(Open::doc)
    }

    /// Text of body paragraph `block`, if it is one.
    pub fn paragraph_text(&self, block: u32) -> Option<String> {
        self.rich.as_ref()?.session.paragraph_text(block as usize)
    }

    /// Blocks of the open DOCX or ODT document.
    pub fn block_count(&self) -> usize {
        self.rich
            .as_ref()
            .map_or(0, |open| open.session.block_count())
    }

    /// Pages of the current layout.
    pub fn page_count(&self, fonts: &FontStore) -> Result<usize, WebErrorCode> {
        let open = self.rich.as_ref().ok_or(WebErrorCode::Conflict)?;
        open.reach_all(fonts, self.clock)?;
        Ok(open.laid(fonts, self.clock)?.layout.pages().len())
    }

    /// Take back the last applied edit. Every applied operation is its own step.
    /// The shell sends `DocEdit::Undo`, which is journaled like any other operation.
    pub fn undo(&mut self) -> bool {
        self.rich.as_mut().is_some_and(|open| open.history(true))
    }

    /// Apply again the edit `undo` took back.
    pub fn redo(&mut self) -> bool {
        self.rich.as_mut().is_some_and(|open| open.history(false))
    }

    fn open_rich(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        if bytes.len() > self.max_input_bytes {
            return Err(WebErrorCode::Limit);
        }
        let session = EditSession::open(bytes).map_err(error_code)?;
        // The rules of the desktop app. Word's "Restrict editing" lets a file be read, or
        // only filled in or commented, which is not offered here. An edit would take a
        // signature away, and that is not done without asking.
        let held = if session.document().editing_restricted() {
            Some(PatchStatus::Restricted)
        } else if session.document().is_signed() {
            Some(PatchStatus::Signed)
        } else {
            None
        };
        // Edit only a file that was read whole and that the writer takes as it is. What
        // the page only shows, such as tracked changes, notes and floating pictures, is
        // kept by the writer. It can still refuse an edited file, and `export` says so.
        let editable = (format == LocalFormat::Docx
            || (format == LocalFormat::Odt
                && bytes.windows(21).any(|s| s == b"META-INF/manifest.xml")
                && nosos_core::write::write_odt(session.document()).is_ok()))
            && held.is_none()
            && session.ensure_editable().is_ok()
            && nosos_core::write::write_docx(session.document()).is_ok();
        let shape = match format {
            LocalFormat::Odt => shape(session.document()),
            _ => 0,
        };
        let open = Open {
            format,
            session,
            original: bytes.to_vec(),
            shape,
            editable,
            held,
            typing: None,
            next: None,
            draft: None,
            left: HashMap::new(),
            reached: HashMap::new(),
            set: HashSet::new(),
            undone: None,
            over: None,
            layout: RefCell::new(None),
            changed: Cell::new(Changed::Nothing),
            layouts: Cell::new(0),
            shown: Cell::new(0),
            rasters: RefCell::new(Vec::new()),
            aside_fields: OnceCell::new(),
        };
        let meta = open.meta();
        self.rich = Some(open);
        Ok(meta)
    }
}

impl EngineSession for NososAdapter {
    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        self.close();
        if !matches!(format, LocalFormat::Docx | LocalFormat::Odt) {
            return self.plain.open(format, bytes);
        }
        let started = (self.clock)();
        let result = self.open_rich(format, bytes);
        let bucket = duration_bucket((self.clock)().saturating_sub(started));
        match &result {
            Ok(meta) => tracing::info!(
                name: "nosos.open",
                engine = "nosos",
                op_kind = "open",
                direction = direction(meta.rtl),
                duration_bucket = bucket,
                outcome = "ok",
                "document opened"
            ),
            Err(code) => tracing::warn!(
                name: "nosos.open",
                engine = "nosos",
                op_kind = "open",
                duration_bucket = bucket,
                outcome = "failed",
                code = code.as_str(),
                "document refused"
            ),
        }
        result
    }

    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode> {
        self.close();
        self.plain.create(rtl)
    }

    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        // A new format requires a fresh session. Never discard an open rich document.
        if self.rich.is_some() {
            return Err(WebErrorCode::Unsupported);
        }
        self.close();
        if matches!(format, LocalFormat::PlainText | LocalFormat::Markdown) {
            return self.plain.open(format, &[]);
        }
        if !matches!(format, LocalFormat::Docx | LocalFormat::Odt) {
            return Err(WebErrorCode::Unsupported);
        }
        let session = EditSession::new_blank(rtl);
        let editable = session.ensure_editable().is_ok()
            && nosos_core::write::write_docx(session.document()).is_ok();
        let open = Open {
            format,
            session,
            original: Vec::new(),
            shape: 0,
            editable,
            held: None,
            typing: None,
            next: None,
            draft: None,
            left: HashMap::new(),
            reached: HashMap::new(),
            set: HashSet::new(),
            undone: None,
            over: None,
            layout: RefCell::new(None),
            changed: Cell::new(Changed::Nothing),
            layouts: Cell::new(0),
            shown: Cell::new(0),
            rasters: RefCell::new(Vec::new()),
            aside_fields: OnceCell::new(),
        };
        let meta = open.meta();
        tracing::info!(
            name: "nosos.open",
            engine = "nosos",
            op_kind = "new",
            direction = direction(meta.rtl),
            outcome = "ok",
            "blank document created"
        );
        self.rich = Some(open);
        Ok(meta)
    }

    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let Some(open) = self.rich.as_mut() else {
            return self.plain.apply(op, fonts);
        };
        if !open.editable {
            // Reading mode takes no edits.
            return Err(WebErrorCode::Unsupported);
        }
        open.change(&op.command)
    }

    fn caret(&mut self, ask: &CaretRequest, fonts: &FontStore) -> Result<CaretView, WebErrorCode> {
        self.caret_view(ask, fonts)
    }

    fn copy_text(
        &mut self,
        cell: Option<CellAt>,
        selection: Selection,
        fonts: &FontStore,
    ) -> Result<String, WebErrorCode> {
        self.selected_text(cell, selection, fonts)
    }

    fn locate(&self, point: TextPoint, fonts: &FontStore) -> Result<Caret, WebErrorCode> {
        let open = self.rich.as_ref().ok_or(WebErrorCode::Unsupported)?;
        if !open.editable {
            return Err(WebErrorCode::Unsupported);
        }
        let block = point.block as usize;
        let text = open.paragraph(block)?;
        if text.len() > MAX_CARET_TEXT_BYTES {
            // Too long to edit in place. It is still read and painted.
            return Err(WebErrorCode::Limit);
        }
        let byte =
            nosos_text::clamp_grapheme_boundary(&text, (point.byte as usize).min(text.len()));
        let (rtl, runs, list) = match open.doc().blocks.get(block) {
            Some(Block::Paragraph(paragraph)) => (
                runs_rtl(paragraph, section_rtl(open.doc(), block)),
                mark_runs(paragraph),
                list_level(paragraph),
            ),
            _ => (false, Vec::new(), None),
        };
        open.reach(block, fonts, self.clock)?;
        let laid = open.laid(fonts, self.clock)?;
        let drawn = Drawn::new(open.doc(), &laid.layout);
        let px = |value: f32| (value * PX_PER_PT).round() as i64;
        let wanted = match point.affinity {
            Affinity::Upstream => nosos_text::Affinity::Upstream,
            Affinity::Downstream => nosos_text::Affinity::Downstream,
        };
        let mut bounds: Option<[i64; 4]> = None;
        let mut caret: Option<[i64; 4]> = None;
        for (source, _) in drawn.rows_of(block).filter(|(src, _)| src.cell.is_none()) {
            let Some(top) = drawn.top(source.page) else {
                continue;
            };
            let line = drawn.line(&source);
            let b = line.bounds;
            let rect = [px(b.x), top + px(b.y), px(b.w).max(1), px(b.h).max(1)];
            bounds = Some(match bounds {
                None => rect,
                Some(old) => {
                    let left = old[0].min(rect[0]);
                    let upper = old[1].min(rect[1]);
                    let right = (old[0] + old[2]).max(rect[0] + rect[2]);
                    let lower = (old[1] + old[3]).max(rect[1] + rect[3]);
                    [left, upper, right - left, lower - upper]
                }
            });
            // The line that holds the byte. At a line break the later line wins.
            let range = &line.line.range;
            if byte < range.start || byte > range.end {
                continue;
            }
            let stop = line
                .line
                .carets
                .iter()
                .find(|c| c.byte == byte && c.affinity == wanted)
                .or_else(|| line.line.carets.iter().find(|c| c.byte == byte));
            let x = match stop {
                Some(stop) => stop.x,
                // An empty line: the caret rests at its start edge.
                None if rtl => b.w,
                None => 0.0,
            };
            caret = Some([px(b.x + x), top + px(b.y), 1, px(b.h).max(1)]);
        }
        let bounds = bounds.ok_or(WebErrorCode::Limit)?;
        let caret = caret.unwrap_or([bounds[0], bounds[1], 1, bounds[3]]);
        let narrow = |rect: [i64; 4]| rect.map(|v| v.clamp(0, i64::from(i32::MAX)) as i32);
        Ok(Caret {
            point: TextPoint {
                block: point.block,
                byte: byte.min(u32::MAX as usize) as u32,
                affinity: point.affinity,
            },
            rtl,
            text,
            bounds: narrow(bounds),
            caret: narrow(caret),
            blocks: open.doc().blocks.len().min(u32::MAX as usize) as u32,
            runs,
            list,
        })
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let Some(open) = self.rich.as_ref() else {
            return self.plain.paint(view, limits, fonts);
        };
        let len = checked_len(view.w, view.h, limits.max_surface_px)?;
        let scale = view.scale as f32 / Viewport::UNIT_SCALE as f32;
        let bottom = (i64::from(view.y) + i64::from(view.h)) as f32 / scale.max(f32::MIN_POSITIVE);
        open.reach_y(bottom.ceil() as i64, fonts, self.clock)?;
        let laid = open.laid(fonts, self.clock)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| WebErrorCode::Limit)?;
        data.resize(len, 0);
        for px in data.as_chunks_mut::<4>().0 {
            *px = BACKDROP;
        }
        let size = (i64::from(view.w), i64::from(view.h));
        let render_scale = scale * PX_PER_PT;
        let mut partial = false;
        // Pages start where the caret and a press are told they do, at every scale. Whole
        // pixels of each page and gap would add up to another place further down.
        let mut start = 0i64;
        let mut rasters = open.rasters.borrow_mut();
        // A raster of another layout or at another scale is void.
        let key = (render_scale.to_bits(), laid.serial);
        rasters.retain(|kept| (kept.scale, kept.serial) == key);
        for (index, page) in laid.layout.pages().iter().enumerate() {
            let page_size = (
                (page.width * render_scale).ceil() as i64,
                (page.height * render_scale).ceil() as i64,
            );
            let top = (start as f64 * f64::from(scale)).round() as i64;
            let at = (-i64::from(view.x), top - i64::from(view.y));
            if at.1 >= size.1 {
                break;
            }
            open.shown.set(index);
            if at.1 + page_size.1 > 0 && at.0 < size.0 && at.0 + page_size.0 > 0 {
                let cached = rasters.iter().position(|kept| kept.page == index);
                if let Some(cached) = cached {
                    let kept = &rasters[cached];
                    partial |= kept.partial;
                    blit(&mut data, size, &kept.data, kept.size, at);
                } else {
                    match nosos_render::render_checked(page, render_scale, &AtomicBool::new(false))
                    {
                        Ok(rendered) => {
                            let page_partial = rendered.partial || page.truncated;
                            partial |= page_partial;
                            let raster = (
                                i64::from(rendered.pixmap.width()),
                                i64::from(rendered.pixmap.height()),
                            );
                            let pixels = rendered.pixmap.data();
                            blit(&mut data, size, pixels, raster, at);
                            keep_raster(
                                &mut rasters,
                                Raster {
                                    page: index,
                                    scale: key.0,
                                    serial: key.1,
                                    size: raster,
                                    partial: page_partial,
                                    data: Vec::new(),
                                },
                                pixels,
                            );
                        }
                        // A page over the raster limits is left out, and the frame says so.
                        Err(_) => partial = true,
                    }
                }
            }
            let most = (PAPER_EDGE * scale).ceil() as i64;
            fill_edge(&mut data, size, page_size, at, most);
            start += (page.height * PX_PER_PT).ceil() as i64 + PAGE_GAP;
        }
        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            // Pages are opaque, so premultiplied and straight pixels are the same.
            premultiplied: true,
            partial,
            data,
        })
    }

    fn describe(&self, window: Window, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let Some(open) = self.rich.as_ref() else {
            return self.plain.describe(window, fonts);
        };
        let doc = open.doc();
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let mut clipped = false;
        let mut upserts = Vec::new();
        for index in start..doc.blocks.len().min(start.saturating_add(len)) {
            if !push_block_nodes(doc, index, &mut upserts, &mut clipped) {
                break;
            }
        }
        // Content that is missing comes first. A document that is only read says so
        // for every window of it, also one that stops before the last block: the two
        // are different facts, and a window is not missing content.
        // A reason to only read comes before all of it: it holds for the whole document.
        let status = if let Some(held) = open.held {
            held
        } else if clipped || doc.truncated {
            PatchStatus::Partial
        } else if !open.editable {
            PatchStatus::ReadOnly
        } else if start.saturating_add(len) < doc.blocks.len() {
            PatchStatus::Partial
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: open.fingerprint(),
            upserts,
            removed: Vec::new(),
            focus: None,
            status,
        })
    }

    fn hit(&self, point: Point, fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let Some(open) = self.rich.as_ref() else {
            return self.plain.hit(point, fonts);
        };
        open.reach_y(i64::from(point.y), fonts, self.clock)?;
        let laid = open.laid(fonts, self.clock)?;
        let point = Drawn::new(open.doc(), &laid.layout)
            .hit_body(point)
            .ok_or(WebErrorCode::Unsupported)?;
        Ok(Selection {
            anchor: point,
            focus: point,
        })
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        let Some(open) = self.rich.as_ref() else {
            return self.plain.export(format);
        };
        let started = (self.clock)();
        let result = if format != open.format {
            // Another format would be a conversion, which is never a silent save.
            Err(WebErrorCode::UnsafeExport)
        } else if !open.session.is_dirty() && !open.original.is_empty() {
            Ok(open.original.clone())
        } else if !open.editable {
            Err(WebErrorCode::UnsafeExport)
        } else {
            match open.saved() {
                Ok(bytes) if bytes.len() > self.max_export_bytes => Err(WebErrorCode::Limit),
                Ok(bytes) => Ok(bytes),
                // The writer refuses what it cannot keep. It is never worked around.
                Err(_) => Err(WebErrorCode::UnsafeExport),
            }
        };
        let bucket = duration_bucket((self.clock)().saturating_sub(started));
        match &result {
            Ok(_) => tracing::info!(
                name: "nosos.export",
                engine = "nosos",
                op_kind = "export",
                duration_bucket = bucket,
                outcome = "ok",
                "document exported"
            ),
            Err(code) => tracing::warn!(
                name: "nosos.export",
                engine = "nosos",
                op_kind = "export",
                duration_bucket = bucket,
                outcome = "failed",
                code = code.as_str(),
                "export refused"
            ),
        }
        result
    }

    fn close(&mut self) {
        self.rich = None;
        self.recipients = None;
        self.plain.close();
    }

    fn studio_ask(&mut self, ask: &StudioAsk, bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        self.merge_ask(ask, bytes)
    }

    fn studio_letters(
        &mut self,
        first: u32,
        count: u32,
        arabic: bool,
    ) -> Result<Vec<u8>, WebErrorCode> {
        self.merge_letters(first, count, arabic)
    }
}
