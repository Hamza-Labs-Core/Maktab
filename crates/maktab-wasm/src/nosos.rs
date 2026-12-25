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
    marks, Caret, Command, DocEdit, FormatPatch, MarkRun, Meta, Op, Point, TextEdit, Typed,
    Viewport, Window, MAX_LIST_LEVEL,
};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::text::MAX_WINDOW_TEXT_BYTES;
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use nosos_core::edit::{
    typed_format, DocPos, DocRange, EditSession, ParaFormatPatch, RunFormatPatch, MAX_INSERT_BYTES,
};
use nosos_core::{Block, BodyLine, Document, Format, Page, Paragraph};
use std::cell::{Ref, RefCell};
use std::sync::atomic::AtomicBool;

/// Document pixels per point: pages are laid out in points and shown at 96 dpi.
const PX_PER_PT: f32 = 96.0 / 72.0;

/// Space between stacked pages, in document pixels.
const PAGE_GAP: i64 = 16;

/// Workspace colour around the pages. Opaque, so nothing shows through a frame.
const BACKDROP: [u8; 4] = [229, 231, 235, 255];

/// Marks the identifier of a table cell node, which is never a body block index.
const CELL_NODE: u64 = 1 << 62;

struct Laid {
    revision: u64,
    epoch: u32,
    pages: Vec<Page>,
    lines: Vec<BodyLine>,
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
    revision: u64,
    epoch: u32,
    size: (i64, i64),
    partial: bool,
    data: Vec<u8>,
}

struct Open {
    format: LocalFormat,
    session: EditSession,
    /// The file as it was opened, returned by an export until something changes.
    original: Vec<u8>,
    editable: bool,
    /// Why the document is only read, when its author or a signature is the reason.
    held: Option<PatchStatus>,
    /// The look chosen for the run that is being typed, as the desktop app keeps it.
    /// The engine joins typed text to one undo step only while its look stays the
    /// same, and typed text gets more of a look than was asked for, such as its author.
    typing: Option<(FormatPatch, Format)>,
    layout: RefCell<Option<Laid>>,
    /// Rasters of the pages last in view, oldest first.
    rasters: RefCell<Vec<Raster>>,
}

/// One Nosos session: at most one open document.
pub struct NososAdapter {
    plain: TestAdapter,
    max_input_bytes: usize,
    max_export_bytes: usize,
    clock: fn() -> u64,
    rich: Option<Open>,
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
        let mut bits = 0;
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
/// switches set for the next typed text on top.
fn typing_format(paragraph: &Paragraph, offset: usize, patch: FormatPatch) -> Format {
    let mut format = typed_format(paragraph, offset);
    RunFormatPatch {
        bold: patch.bold,
        italic: patch.italic,
        underline: patch.underline,
        ..RunFormatPatch::default()
    }
    .apply_to(&mut format);
    format
}

fn paragraph_rtl(paragraph: &Paragraph, text: &str) -> bool {
    paragraph.format.bidi.unwrap_or(false)
        || paragraph.format.rtl
        || text
            .chars()
            .find(|ch| ch.is_alphabetic())
            .is_some_and(is_rtl)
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
            Block::Paragraph(paragraph) => paragraph_rtl(paragraph, &paragraph_text(paragraph)),
            _ => false,
        })
    })
}

/// Canonical state of the document: its blocks in order with their text and the
/// character formatting an edit can change. Local only, never logged.
fn fingerprint(format: LocalFormat, doc: &Document) -> [u8; 32] {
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
    index: usize,
    block: &Block,
    upserts: &mut Vec<Node>,
    clipped: &mut bool,
) -> bool {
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
                    let id = CELL_NODE
                        | ((index as u64 & 0xFFFF_FFFF) << 28)
                        | ((row as u64 & 0x3FFF) << 14)
                        | (col as u64 & 0x3FFF);
                    let paragraphs: Vec<&Paragraph> = cell.paragraphs.iter().collect();
                    upserts.push(paragraph_node(id, Role::Cell, &paragraphs, clipped));
                }
            }
        }
        Block::Break => {}
    }
    true
}

fn paragraph_node(id: u64, role: Role, paragraphs: &[&Paragraph], clipped: &mut bool) -> Node {
    let mut text = String::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&paragraph_text(paragraph));
    }
    let rtl = paragraphs
        .first()
        .is_some_and(|paragraph| paragraph_rtl(paragraph, &text));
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

impl Open {
    fn doc(&self) -> &Document {
        self.session.document()
    }

    /// Text of body paragraph `block`. A table or a page break is not one.
    fn paragraph(&self, block: usize) -> Result<String, WebErrorCode> {
        match self.doc().blocks.get(block) {
            Some(Block::Paragraph(paragraph)) => Ok(paragraph_text(paragraph)),
            Some(_) => Err(WebErrorCode::Unsupported),
            None => Err(WebErrorCode::Conflict),
        }
    }

    /// Replace a byte range of one body paragraph. Everything is validated first: a
    /// refused edit leaves the document untouched.
    /// `join` lets one inserted character join the undo step of the character typed
    /// right before it. Anything else is an undo step of its own. `format` is set on
    /// the inserted text, over what it would inherit.
    fn replace(
        &mut self,
        edit: &TextEdit,
        join: bool,
        format: FormatPatch,
    ) -> Result<Patch, WebErrorCode> {
        let block = edit.block as usize;
        let text = self.paragraph(block)?;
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
        let before = self.session.block_count();
        // One character typed at the caret starts a typing run, or continues the run
        // when the shell says so. Anything else stands alone.
        let typed = start == end
            && nosos_text::is_single_grapheme(&edit.text)
            && !edit.text.contains(['\n', '\r']);
        if !join {
            self.session.break_typing_coalesce();
        }
        let chosen = self
            .typing
            .take()
            .filter(|(patch, _)| join && *patch == format);
        let explicit = match (chosen, self.doc().blocks.get(block)) {
            (Some((_, look)), _) => Some(look),
            (None, Some(Block::Paragraph(paragraph))) if !format.is_empty() => {
                Some(typing_format(paragraph, start, format))
            }
            _ => None,
        };
        let caret = if typed {
            self.session
                .insert_text(
                    DocPos::new(block, start),
                    &edit.text,
                    explicit.as_ref(),
                    true,
                )
                .map_err(error_code)?
        } else {
            self.session.break_typing_coalesce();
            let range = DocRange::new(DocPos::new(block, start), DocPos::new(block, end));
            let caret = self
                .session
                .replace_selection(range, &edit.text, explicit.as_ref())
                .map_err(error_code)?;
            self.session.break_typing_coalesce();
            caret
        };
        if typed {
            self.typing = explicit.map(|look| (format, look));
        }

        let doc = self.doc();
        let added = doc.blocks.len().saturating_sub(before);
        let mut clipped = false;
        let upserts: Vec<Node> = doc
            .blocks
            .iter()
            .enumerate()
            .skip(block)
            .take((added + 1).min(MAX_PATCH_NODES))
            .filter_map(|(index, block)| match block {
                Block::Paragraph(paragraph) => Some(paragraph_node(
                    index as u64,
                    Role::Paragraph,
                    &[&**paragraph],
                    &mut clipped,
                )),
                _ => None,
            })
            .collect();
        // New paragraphs move every later block: the shell describes them again.
        let status = if clipped || added > 0 {
            PatchStatus::Partial
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: fingerprint(self.format, doc),
            upserts,
            removed: Vec::new(),
            focus: Some(caret.block as u64),
            status,
        })
    }

    /// Split, join, format, undo or redo. Each one is a single undo step.
    fn restructure(&mut self, edit: DocEdit) -> Result<Patch, WebErrorCode> {
        let before = self.session.block_count();
        let stop = |text: &str, at: u32| is_stop(text, at as usize);
        self.session.break_typing_coalesce();
        self.typing = None;
        // First changed block, how many blocks to describe again, and the focus.
        let (from, count, focus) = match edit {
            DocEdit::Split { block, offset } => {
                let text = self.paragraph(block as usize)?;
                if !stop(&text, offset) {
                    return Err(WebErrorCode::Conflict);
                }
                let caret = self
                    .session
                    .split_paragraph(DocPos::new(block as usize, offset as usize))
                    .map_err(error_code)?;
                (block as usize, 2, Some(caret.block))
            }
            DocEdit::MergePrevious { block } => {
                let block = block as usize;
                if block == 0 {
                    return Err(WebErrorCode::Conflict);
                }
                self.paragraph(block)?;
                let caret = self
                    .session
                    .merge_with_previous(block)
                    .map_err(error_code)?;
                (caret.block, 1, Some(caret.block))
            }
            DocEdit::Format {
                block,
                start,
                end,
                patch,
            } => {
                let text = self.paragraph(block as usize)?;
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
                self.session
                    .apply_run_format(range, &patch)
                    .map_err(error_code)?;
                (block, 1, Some(block))
            }
            DocEdit::Erase { block, start, end } => {
                let text = self.paragraph(block as usize)?;
                if start >= end || !stop(&text, start) || !stop(&text, end) {
                    return Err(WebErrorCode::Conflict);
                }
                let block = block as usize;
                let range = DocRange::new(
                    DocPos::new(block, start as usize),
                    DocPos::new(block, end as usize),
                );
                self.session.delete_words(range).map_err(error_code)?;
                (block, 1, Some(block))
            }
            DocEdit::Undo => {
                if !self.session.undo() {
                    // Nothing to take back. The operation is refused, not recorded.
                    return Err(WebErrorCode::Conflict);
                }
                (0, 0, None)
            }
            DocEdit::Redo => {
                if !self.session.redo() {
                    return Err(WebErrorCode::Conflict);
                }
                (0, 0, None)
            }
            DocEdit::List { block, level } => {
                let index = block as usize;
                self.paragraph(index)?;
                let (current, list) = match self.doc().blocks.get(index) {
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
                self.session
                    .apply_paragraph_format(index, index, &patch)
                    .map_err(error_code)?;
                // The engine numbers the list again: every item of it may read
                // differently now, so all of them are described again.
                let holds = |p: &Paragraph| p.format.list == list;
                let items = self
                    .doc()
                    .blocks
                    .iter()
                    .enumerate()
                    .filter_map(|(at, block)| {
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
                let (first, last) = items.fold((index, index), |(low, high), at| {
                    (low.min(at), high.max(at))
                });
                (first, last - first + 1, Some(index))
            }
        };
        self.session.break_typing_coalesce();

        let doc = self.doc();
        let after = doc.blocks.len();
        let mut clipped = false;
        let mut upserts: Vec<Node> = Vec::new();
        for (index, block) in doc.blocks.iter().enumerate().skip(from).take(count) {
            if !push_block_nodes(index, block, &mut upserts, &mut clipped) {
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
            || matches!(edit, DocEdit::Undo | DocEdit::Redo)
            || count > MAX_PATCH_NODES;
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: fingerprint(self.format, doc),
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

    fn meta(&self) -> Meta {
        Meta {
            format: self.format,
            blocks: self.session.block_count().min(u32::MAX as usize) as u32,
            editable: self.editable,
            rtl: document_rtl(self.doc()),
            fingerprint: fingerprint(self.format, self.doc()),
        }
    }

    /// The layout of the current revision with the current faces, computed once.
    fn laid(&self, fonts: &FontStore, clock: fn() -> u64) -> Result<Ref<'_, Laid>, WebErrorCode> {
        let (revision, epoch) = (self.session.revision(), fonts.epoch());
        let fresh = self
            .layout
            .borrow()
            .as_ref()
            .is_some_and(|laid| laid.revision == revision && laid.epoch == epoch);
        if !fresh {
            let started = clock();
            register_fonts(fonts);
            let result = if self.editable {
                nosos_core::layout_for_editing(self.doc())
            } else {
                // Reading mode: pages only, with no source positions to edit by.
                nosos_core::layout(self.doc()).map(|pages| (pages, Vec::new()))
            };
            let bucket = duration_bucket(clock().saturating_sub(started));
            let rtl = direction(document_rtl(self.doc()));
            match result {
                Ok((pages, lines)) => {
                    tracing::info!(
                        name: "nosos.layout",
                        engine = "nosos",
                        op_kind = "layout",
                        direction = rtl,
                        duration_bucket = bucket,
                        outcome = "ok",
                        "document laid out"
                    );
                    *self.layout.borrow_mut() = Some(Laid {
                        revision,
                        epoch,
                        pages,
                        lines,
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
        }
    }

    /// Canonical state fingerprint of the open document.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        match &self.rich {
            Some(open) => Some(fingerprint(open.format, open.doc())),
            None => self.plain.fingerprint(),
        }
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
        Ok(open.laid(fonts, self.clock)?.pages.len())
    }

    /// Take back the last applied edit. Every applied operation is its own step.
    /// The shell sends `DocEdit::Undo`, which is journaled like any other operation.
    pub fn undo(&mut self) -> bool {
        self.rich.as_mut().is_some_and(|open| open.session.undo())
    }

    /// Apply again the edit `undo` took back.
    pub fn redo(&mut self) -> bool {
        self.rich.as_mut().is_some_and(|open| open.session.redo())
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
        let editable = format == LocalFormat::Docx
            && held.is_none()
            && session.ensure_editable().is_ok()
            && nosos_core::write::write_docx(session.document()).is_ok();
        let open = Open {
            format,
            session,
            original: bytes.to_vec(),
            editable,
            held,
            typing: None,
            layout: RefCell::new(None),
            rasters: RefCell::new(Vec::new()),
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
        self.close();
        // Only DOCX is written back, so only DOCX starts blank.
        if format != LocalFormat::Docx {
            return Err(WebErrorCode::Unsupported);
        }
        let session = EditSession::new_blank(rtl);
        let editable = session.ensure_editable().is_ok()
            && nosos_core::write::write_docx(session.document()).is_ok();
        let open = Open {
            format,
            session,
            original: Vec::new(),
            editable,
            held: None,
            typing: None,
            layout: RefCell::new(None),
            rasters: RefCell::new(Vec::new()),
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
        if !matches!(
            op.command,
            Command::Text(_) | Command::Type(_) | Command::Doc(_)
        ) {
            return Err(WebErrorCode::Unsupported);
        }
        if !open.editable {
            // Reading mode takes no edits.
            return Err(WebErrorCode::Unsupported);
        }
        match &op.command {
            Command::Text(edit) => open.replace(edit, false, FormatPatch::default()),
            Command::Type(Typed { edit, join, format }) => open.replace(edit, *join, *format),
            Command::Doc(edit) => open.restructure(*edit),
            _ => Err(WebErrorCode::Unsupported),
        }
    }

    fn locate(&self, point: TextPoint, fonts: &FontStore) -> Result<Caret, WebErrorCode> {
        let open = self.rich.as_ref().ok_or(WebErrorCode::Unsupported)?;
        if !open.editable {
            return Err(WebErrorCode::Unsupported);
        }
        let block = point.block as usize;
        let text = open.paragraph(block)?;
        if text.len() > MAX_WINDOW_TEXT_BYTES {
            // Too long to edit in place. It is still read and painted.
            return Err(WebErrorCode::Limit);
        }
        let byte =
            nosos_text::clamp_grapheme_boundary(&text, (point.byte as usize).min(text.len()));
        let (rtl, runs, list) = match open.doc().blocks.get(block) {
            Some(Block::Paragraph(paragraph)) => (
                paragraph_rtl(paragraph, &text),
                mark_runs(paragraph),
                list_level(paragraph),
            ),
            _ => (false, Vec::new(), None),
        };
        let laid = open.laid(fonts, self.clock)?;
        // Pages are stacked from the top, in document pixels at scale one.
        let mut tops = Vec::with_capacity(laid.pages.len());
        let mut top = 0i64;
        for page in &laid.pages {
            tops.push(top);
            top += (page.height * PX_PER_PT).ceil() as i64 + PAGE_GAP;
        }
        let px = |value: f32| (value * PX_PER_PT).round() as i64;
        let wanted = match point.affinity {
            Affinity::Upstream => nosos_text::Affinity::Upstream,
            Affinity::Downstream => nosos_text::Affinity::Downstream,
        };
        let mut bounds: Option<[i64; 4]> = None;
        let mut caret: Option<[i64; 4]> = None;
        for source in laid
            .lines
            .iter()
            .filter(|source| source.block == block && source.cell.is_none())
        {
            let (Some(page), Some(top)) = (laid.pages.get(source.page), tops.get(source.page))
            else {
                continue;
            };
            let Some(line) = page.lines.get(source.line) else {
                continue;
            };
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
        let bounds = bounds.ok_or(WebErrorCode::Conflict)?;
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
        let laid = open.laid(fonts, self.clock)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| WebErrorCode::Limit)?;
        for _ in 0..len / 4 {
            data.extend_from_slice(&BACKDROP);
        }
        let size = (i64::from(view.w), i64::from(view.h));
        let render_scale = scale * PX_PER_PT;
        let gap = (PAGE_GAP as f32 * scale).round() as i64;
        let mut partial = false;
        let mut top = 0i64;
        let mut rasters = open.rasters.borrow_mut();
        // A raster of another revision, of other faces or at another scale is void.
        let key = (render_scale.to_bits(), laid.revision, laid.epoch);
        rasters.retain(|kept| (kept.scale, kept.revision, kept.epoch) == key);
        for (index, page) in laid.pages.iter().enumerate() {
            let page_size = (
                (page.width * render_scale).ceil() as i64,
                (page.height * render_scale).ceil() as i64,
            );
            let at = (-i64::from(view.x), top - i64::from(view.y));
            if at.1 >= size.1 {
                break;
            }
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
                                    revision: key.1,
                                    epoch: key.2,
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
            top += page_size.1 + gap;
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
        for (index, block) in doc.blocks.iter().enumerate().skip(start).take(len) {
            if !push_block_nodes(index, block, &mut upserts, &mut clipped) {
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
            fingerprint: fingerprint(open.format, doc),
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
        let laid = open.laid(fonts, self.clock)?;
        // Find the page under the point. Pages are stacked from the top.
        let (x, y) = (i64::from(point.x), i64::from(point.y));
        let mut top = 0i64;
        let mut found = None;
        for (index, page) in laid.pages.iter().enumerate() {
            let height = (page.height * PX_PER_PT).ceil() as i64;
            if y < top + height + PAGE_GAP || index + 1 == laid.pages.len() {
                found = Some((index, page, top));
                break;
            }
            top += height + PAGE_GAP;
        }
        let (index, page, top) = found.ok_or(WebErrorCode::Unsupported)?;
        let (px, py) = (x as f32 / PX_PER_PT, (y - top) as f32 / PX_PER_PT);
        // Nearest body line. Cells, headers and notes are not body offsets.
        let distance = |line: &nosos_core::TextLine| {
            let b = line.bounds;
            (b.x - px)
                .max(px - b.x - b.w)
                .max(0.0)
                .hypot((b.y - py).max(py - b.y - b.h).max(0.0))
        };
        let (source, line) = laid
            .lines
            .iter()
            .filter(|source| source.page == index && source.cell.is_none())
            .filter_map(|source| page.lines.get(source.line).map(|line| (source, line)))
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
            .ok_or(WebErrorCode::Unsupported)?;
        let caret = line.line.hit(px - line.bounds.x);
        let text = open
            .session
            .paragraph_text(source.block)
            .ok_or(WebErrorCode::Unsupported)?;
        let byte = nosos_text::clamp_grapheme_boundary(&text, caret.byte.min(text.len()));
        let point = TextPoint {
            block: source.block.min(u32::MAX as usize) as u32,
            byte: byte.min(u32::MAX as usize) as u32,
            affinity: match caret.affinity {
                nosos_text::Affinity::Upstream => Affinity::Upstream,
                nosos_text::Affinity::Downstream => Affinity::Downstream,
            },
        };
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
        } else if format != LocalFormat::Docx {
            Err(WebErrorCode::UnsafeExport)
        } else {
            match nosos_core::write::write_docx(open.doc()) {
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
        self.plain.close();
    }
}
