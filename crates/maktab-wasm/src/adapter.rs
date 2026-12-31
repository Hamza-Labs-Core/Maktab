//! Deterministic test adapter behind every engine feature until the real engine
//! adapters land (S01-03 to S01-06).
//!
//! It keeps a small canonical document per command family, lays text out with the
//! advances of the runtime-registered faces, and rasterizes plain rectangles. It links
//! no engine crate, embeds no font and has no clock, randomness or I/O, so a replay of
//! the same operations always reproduces the same fingerprint and the same pixels.

use crate::dispatch::{Changed, EngineSession};
use crate::fonts::{sha256, FontStore};
use crate::limits::Limits;
use crate::pixels::{checked_len, Surface};
use maktab_protocol::web::frame::{Command, Meta, Op, PdfEdit, Point, Typed, Viewport, Window};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_PATCH_NODES,
};
use maktab_protocol::web::scene::{Redraw, RedrawnArea};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use std::collections::BTreeMap;

/// Most cells, rotations or nodes one test document keeps.
const MAX_ENTRIES: usize = 65_536;

/// Layout constants in document pixels at scale 1.
const PAGE_WIDTH: i64 = 816;
const LINE_HEIGHT: i64 = 24;
const FONT_PX: i64 = 16;
const MARGIN: i64 = 8;
const BAR_HEIGHT: i64 = 14;
const ACCENT_ROWS: i64 = 4;

#[derive(Clone, Debug)]
struct Document {
    format: LocalFormat,
    rtl: bool,
    blocks: Vec<String>,
    cells: BTreeMap<(u32, u32, u32), String>,
    rotations: BTreeMap<u32, u8>,
    nodes: BTreeMap<u64, (i32, i32)>,
    source_digest: [u8; 32],
}

/// Test adapter for one engine.
#[derive(Clone, Debug)]
pub struct TestAdapter {
    engine: WebEngine,
    max_input_bytes: usize,
    document: Option<Document>,
    /// The numbers of the sharp pictures it still knows: the one on screen and a newer one.
    pictures: [u32; 2],
}

struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    /// Straight RGBA.
    color: [u8; 4],
}

fn is_rtl(ch: char) -> bool {
    matches!(ch as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

fn text_is_rtl(text: &str) -> bool {
    text.chars()
        .find(|ch| ch.is_alphabetic())
        .is_some_and(is_rtl)
}

fn accent(engine: WebEngine) -> [u8; 3] {
    match engine {
        WebEngine::Nosos => [37, 99, 235],
        WebEngine::Wathaeq => [220, 38, 38],
        WebEngine::Jadawel => [22, 163, 74],
        WebEngine::Rosoom => [147, 51, 234],
        WebEngine::Shara2e7 => [234, 88, 12],
    }
}

impl Document {
    fn fingerprint(&self) -> [u8; 32] {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(self.format.as_str().as_bytes());
        bytes.push(u8::from(self.rtl));
        bytes.extend_from_slice(&self.source_digest);
        bytes.extend_from_slice(&(self.blocks.len() as u64).to_le_bytes());
        for block in &self.blocks {
            bytes.extend_from_slice(&(block.len() as u64).to_le_bytes());
            bytes.extend_from_slice(block.as_bytes());
        }
        bytes.extend_from_slice(&(self.cells.len() as u64).to_le_bytes());
        for ((sheet, row, col), input) in &self.cells {
            for part in [sheet, row, col] {
                bytes.extend_from_slice(&part.to_le_bytes());
            }
            bytes.extend_from_slice(&(input.len() as u64).to_le_bytes());
            bytes.extend_from_slice(input.as_bytes());
        }
        bytes.extend_from_slice(&(self.rotations.len() as u64).to_le_bytes());
        for (page, turns) in &self.rotations {
            bytes.extend_from_slice(&page.to_le_bytes());
            bytes.push(*turns);
        }
        bytes.extend_from_slice(&(self.nodes.len() as u64).to_le_bytes());
        for (node, (x, y)) in &self.nodes {
            bytes.extend_from_slice(&node.to_le_bytes());
            bytes.extend_from_slice(&x.to_le_bytes());
            bytes.extend_from_slice(&y.to_le_bytes());
        }
        sha256(&bytes)
    }

    fn meta(&self) -> Meta {
        Meta {
            format: self.format,
            blocks: self.blocks.len().min(u32::MAX as usize) as u32,
            editable: true,
            rtl: self.rtl,
            across: [0; 4],
            fingerprint: self.fingerprint(),
        }
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        self.blocks.iter().flat_map(|block| block.split('\n'))
    }
}

/// Advance of one line in document pixels, and whether any character had no face.
fn measure(line: &str, fonts: &FontStore) -> (i64, bool) {
    let mut width = 0i64;
    let mut substituted = false;
    for ch in line.chars() {
        if ch.is_control() {
            continue;
        }
        match fonts.glyph(ch) {
            Some(glyph) => {
                width += i64::from(glyph.advance) * FONT_PX / i64::from(glyph.units_per_em.max(1));
            }
            None => {
                // No installed face maps this character: reserve half an em and
                // disclose the substitution.
                substituted |= !ch.is_whitespace();
                width += FONT_PX / 2;
            }
        }
    }
    (width, substituted)
}

fn substituted(text: &str, fonts: &FontStore) -> bool {
    text.chars()
        .any(|ch| !ch.is_control() && !ch.is_whitespace() && fonts.glyph(ch).is_none())
}

fn block_node(index: usize, text: &str) -> Node {
    Node {
        id: index as u64,
        role: Role::Paragraph,
        rtl: text_is_rtl(text),
        text: text.to_owned(),
    }
}

impl TestAdapter {
    pub fn new(engine: WebEngine) -> Self {
        Self {
            engine,
            max_input_bytes: Limits::for_engine(engine).max_input_bytes as usize,
            document: None,
            pictures: [0; 2],
        }
    }

    fn document(&self) -> Result<&Document, WebErrorCode> {
        self.document.as_ref().ok_or(WebErrorCode::Conflict)
    }

    /// Canonical state fingerprint of the open document.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        self.document.as_ref().map(Document::fingerprint)
    }

    fn rects(&self, doc: &Document, fonts: &FontStore) -> Vec<Rect> {
        let ink = [32, 32, 48, 255];
        let missing = [200, 60, 60, 255];
        let mut rects = Vec::new();
        for (index, line) in doc.lines().enumerate() {
            let (width, substituted) = measure(line, fonts);
            let width = width.min(PAGE_WIDTH - 2 * MARGIN);
            if width == 0 {
                continue;
            }
            let x = if text_is_rtl(line) {
                PAGE_WIDTH - MARGIN - width
            } else {
                MARGIN
            };
            rects.push(Rect {
                x,
                y: MARGIN + ACCENT_ROWS + index as i64 * LINE_HEIGHT,
                w: width,
                h: BAR_HEIGHT,
                color: if substituted { missing } else { ink },
            });
        }
        let [r, g, b] = accent(self.engine);
        for ((sheet, row, col), input) in &doc.cells {
            let (width, _) = measure(input, fonts);
            rects.push(Rect {
                x: MARGIN + i64::from(*col % 8) * 96,
                y: MARGIN + ACCENT_ROWS + i64::from(*row % 64) * LINE_HEIGHT + i64::from(*sheet),
                w: width.clamp(4, 92),
                h: BAR_HEIGHT,
                color: [r, g, b, 255],
            });
        }
        for (page, turns) in &doc.rotations {
            let (w, h) = if turns % 2 == 0 { (60, 80) } else { (80, 60) };
            rects.push(Rect {
                x: MARGIN + i64::from(*page % 8) * 96,
                y: MARGIN + ACCENT_ROWS,
                w,
                h,
                color: [r, g, b, 255],
            });
        }
        for (x, y) in doc.nodes.values() {
            rects.push(Rect {
                x: MARGIN + i64::from(*x),
                y: MARGIN + ACCENT_ROWS + i64::from(*y),
                w: 48,
                h: 32,
                color: [r, g, b, 255],
            });
        }
        rects
    }
}

impl EngineSession for TestAdapter {
    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        if format.engine() != self.engine {
            return Err(WebErrorCode::Unsupported);
        }
        if bytes.len() > self.max_input_bytes {
            return Err(WebErrorCode::Limit);
        }
        let blocks = if format.supports_plain_text_editing() {
            let text = core::str::from_utf8(bytes).map_err(|_| WebErrorCode::Unsupported)?;
            vec![text.to_owned()]
        } else {
            Vec::new()
        };
        let document = Document {
            format,
            rtl: blocks.first().is_some_and(|text| text_is_rtl(text)),
            blocks,
            cells: BTreeMap::new(),
            rotations: BTreeMap::new(),
            nodes: BTreeMap::new(),
            source_digest: sha256(bytes),
        };
        let meta = document.meta();
        self.document = Some(document);
        Ok(meta)
    }

    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode> {
        let document = Document {
            format: self.engine.default_format(),
            rtl,
            blocks: vec![String::new()],
            cells: BTreeMap::new(),
            rotations: BTreeMap::new(),
            nodes: BTreeMap::new(),
            source_digest: [0; 32],
        };
        let meta = document.meta();
        self.document = Some(document);
        Ok(meta)
    }

    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let max_input_bytes = self.max_input_bytes;
        let doc = self.document.as_mut().ok_or(WebErrorCode::Conflict)?;
        // Validate everything first, then commit in one step.
        let node = match &op.command {
            Command::Text(edit) | Command::Type(Typed { edit, .. }) => {
                let block = doc
                    .blocks
                    .get_mut(edit.block as usize)
                    .ok_or(WebErrorCode::Conflict)?;
                let (start, end) = (edit.start as usize, edit.end as usize);
                if start > end
                    || end > block.len()
                    || !block.is_char_boundary(start)
                    || !block.is_char_boundary(end)
                {
                    return Err(WebErrorCode::Conflict);
                }
                if block.len() - (end - start) + edit.text.len() > max_input_bytes {
                    return Err(WebErrorCode::Limit);
                }
                block.replace_range(start..end, &edit.text);
                block_node(edit.block as usize, block)
            }
            Command::Sheet(edit) => {
                let key = (edit.sheet, edit.row, edit.col);
                if doc.cells.len() >= MAX_ENTRIES && !doc.cells.contains_key(&key) {
                    return Err(WebErrorCode::Limit);
                }
                doc.cells.insert(key, edit.input.clone());
                Node {
                    id: (u64::from(edit.row) << 32) | u64::from(edit.col),
                    role: Role::Cell,
                    rtl: text_is_rtl(&edit.input),
                    text: edit.input.clone(),
                }
            }
            Command::Grid(edit) => match edit {
                maktab_protocol::web::sheet::GridEdit::SetInput { at, raw, .. } => {
                    let key = (at.sheet.0, at.row.0, at.col.0);
                    if doc.cells.len() >= MAX_ENTRIES && !doc.cells.contains_key(&key) {
                        return Err(WebErrorCode::Limit);
                    }
                    doc.cells.insert(key, raw.clone());
                    Node {
                        id: (u64::from(at.row.0) << 32) | u64::from(at.col.0),
                        role: Role::Cell,
                        rtl: text_is_rtl(raw),
                        text: raw.clone(),
                    }
                }
                _ => Node {
                    id: 0,
                    role: Role::Cell,
                    rtl: doc.rtl,
                    text: String::new(),
                },
            },
            Command::Pdf(edit) => {
                let (page, quarter_turns) = match edit {
                    PdfEdit::Rotate(slots, delta) => {
                        let page = slots
                            .first()
                            .map_or(0, |s| u32::from_le_bytes([s.0[0], s.0[1], s.0[2], s.0[3]]));
                        let turns = (i32::from(*delta) / 90).rem_euclid(4) as u8;
                        (page, turns)
                    }
                    PdfEdit::Move { slot, .. } => {
                        let page = u32::from_le_bytes([slot.0[0], slot.0[1], slot.0[2], slot.0[3]]);
                        (page, 1)
                    }
                    PdfEdit::Reorder(slots) | PdfEdit::Delete(slots) => {
                        let page = slots
                            .first()
                            .map_or(0, |s| u32::from_le_bytes([s.0[0], s.0[1], s.0[2], s.0[3]]));
                        (page, 1)
                    }
                    PdfEdit::ImportXfdf(_) => return Err(WebErrorCode::Unsupported),
                    PdfEdit::Undo | PdfEdit::Redo => (0, 1),
                };
                if doc.rotations.len() >= MAX_ENTRIES && !doc.rotations.contains_key(&page) {
                    return Err(WebErrorCode::Limit);
                }
                let turns = doc.rotations.entry(page).or_insert(0);
                *turns = (*turns + quarter_turns) % 4;
                Node {
                    id: u64::from(page),
                    role: Role::Page,
                    rtl: false,
                    text: String::new(),
                }
            }
            // Paragraph structure, formatting and history belong to a real text engine.
            Command::Doc(_) | Command::Span(_) | Command::Within(..) | Command::Over(..) => {
                return Err(WebErrorCode::Unsupported)
            }
            Command::Scene(edit) => {
                if doc.nodes.len() >= MAX_ENTRIES && !doc.nodes.contains_key(&edit.node) {
                    return Err(WebErrorCode::Limit);
                }
                let (x, y) = doc.nodes.get(&edit.node).copied().unwrap_or((0, 0));
                let moved = (
                    x.checked_add(edit.dx).ok_or(WebErrorCode::Limit)?,
                    y.checked_add(edit.dy).ok_or(WebErrorCode::Limit)?,
                );
                doc.nodes.insert(edit.node, moved);
                Node {
                    id: edit.node,
                    role: if self.engine == WebEngine::Shara2e7 {
                        Role::Slide
                    } else {
                        Role::Shape
                    },
                    rtl: false,
                    text: String::new(),
                }
            }
            Command::SceneOp(_) | Command::Studio(_) => {
                return Err(WebErrorCode::Unsupported);
            }
        };
        let status = if substituted(&node.text, fonts) {
            PatchStatus::Substituted
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: doc.fingerprint(),
            focus: Some(node.id),
            upserts: vec![node],
            removed: Vec::new(),
            status,
        })
    }

    fn scene_render_tile(
        &mut self,
        _page: u32,
        view: Viewport,
        picture: u32,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        self.pictures = [picture; 2];
        self.paint(view, limits, fonts)
    }

    /// One area at the left top is always another one.
    fn scene_redraw(
        &mut self,
        ask: &Redraw,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Option<Changed>, WebErrorCode> {
        if !self.pictures.contains(&ask.base) {
            return Ok(None);
        }
        self.pictures = [ask.base, ask.picture];
        let (w, h) = (ask.view.w.min(64), ask.view.h.min(32));
        let area = RedrawnArea {
            x: 0,
            y: 0,
            w,
            h,
            from: (0, 0),
        };
        let view = Viewport { w, h, ..ask.view };
        let surface = self.paint(view, limits, fonts)?;
        Ok(Some((vec![area], Some(surface))))
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let doc = self.document()?;
        let len = checked_len(view.w, view.h, limits.max_surface_px)?;
        let (w, h) = (view.w as usize, view.h as usize);
        let straight = self.engine == WebEngine::Wathaeq;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| WebErrorCode::Limit)?;
        data.resize(len, 255);
        let scale = i64::from(view.scale);
        let to_px = |doc_units: i64| doc_units * scale / i64::from(Viewport::UNIT_SCALE);
        let mut fill = |rect: &Rect| {
            let x0 = (to_px(rect.x) - i64::from(view.x)).clamp(0, w as i64) as usize;
            let x1 = (to_px(rect.x + rect.w) - i64::from(view.x)).clamp(0, w as i64) as usize;
            let y0 = (to_px(rect.y) - i64::from(view.y)).clamp(0, h as i64) as usize;
            let y1 = (to_px(rect.y + rect.h) - i64::from(view.y)).clamp(0, h as i64) as usize;
            let [r, g, b, a] = rect.color;
            // Source-over a white page. The result is opaque except in the accent strip.
            let over =
                |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8;
            for y in y0..y1 {
                for px in data[y * w * 4..][x0 * 4..x1 * 4].as_chunks_mut::<4>().0 {
                    *px = [over(r), over(g), over(b), 255];
                }
            }
        };
        for rect in self.rects(doc, fonts) {
            fill(&rect);
        }
        // A translucent accent strip exercises the premultiplied conversion.
        let [r, g, b] = accent(self.engine);
        let alpha = 128u8;
        let strip = if straight {
            [r, g, b, alpha]
        } else {
            let pre = |c: u8| ((u32::from(c) * u32::from(alpha) + 127) / 255) as u8;
            [pre(r), pre(g), pre(b), alpha]
        };
        let rows = (to_px(ACCENT_ROWS) - i64::from(view.y)).clamp(0, h as i64) as usize;
        for px in data[..rows * w * 4].as_chunks_mut::<4>().0 {
            *px = strip;
        }
        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            premultiplied: !straight,
            partial: false,
            data,
        })
    }

    fn describe(&self, window: Window, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let doc = self.document()?;
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let upserts: Vec<Node> = doc
            .blocks
            .iter()
            .enumerate()
            .skip(start)
            .take(len)
            .map(|(index, text)| block_node(index, text))
            .collect();
        let status = if start.saturating_add(len) < doc.blocks.len() {
            PatchStatus::Partial
        } else if upserts.iter().any(|node| substituted(&node.text, fonts)) {
            PatchStatus::Substituted
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: 0,
            view: 0,
            fingerprint: doc.fingerprint(),
            upserts,
            removed: Vec::new(),
            focus: None,
            status,
        })
    }

    fn hit(&self, point: Point, fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let doc = self.document()?;
        let Some(block) = doc.blocks.first() else {
            return Err(WebErrorCode::Unsupported);
        };
        let row = (i64::from(point.y) - MARGIN - ACCENT_ROWS).max(0) / LINE_HEIGHT;
        let mut offset = 0usize;
        let mut target = block.len();
        for (index, line) in block.split('\n').enumerate() {
            if index as i64 == row {
                // Walk whole characters until the advance passes the point.
                let (width, _) = measure(line, fonts);
                let mut x = if text_is_rtl(line) {
                    PAGE_WIDTH - MARGIN - width
                } else {
                    MARGIN
                };
                target = offset + line.len();
                for (byte, ch) in line.char_indices() {
                    let (advance, _) = measure(ch.encode_utf8(&mut [0; 4]), fonts);
                    if i64::from(point.x) < x + advance / 2 {
                        target = offset + byte;
                        break;
                    }
                    x += advance;
                }
                break;
            }
            offset += line.len() + 1;
        }
        let point = TextPoint {
            block: 0,
            byte: target.min(block.len()) as u32,
            affinity: Affinity::Downstream,
        };
        Ok(Selection {
            anchor: point,
            focus: point,
        })
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        let doc = self.document()?;
        // Only the text formats have a writer here. Anything else would be a silent
        // simplification of the original.
        if format != doc.format || !format.supports_plain_text_editing() {
            return Err(WebErrorCode::UnsafeExport);
        }
        Ok(doc.blocks.concat().into_bytes())
    }

    fn close(&mut self) {
        self.document = None;
    }
}
