//! Shara2e7 presentation engine session for the dedicated `shara2e7` WASM worker (`S01-06`).
//!
//! Opens PPTX/ODP decks for viewing via `shara2e7_core::open`. Transitions to editing
//! only when requested (`SceneOp::BeginDeckEdit`) via `DeckSession::import` with a
//! bounded PNG raster callback, capturing the `flattened` flag and rejecting truncated
//! imports. Renders slides isolated via `DeckSession::single_slide` + `to_deck` +
//! `shara2e7_render::render_cancellable` (or `thumbnail` for the slide rail), and
//! exports supported changes via `write_pptx_bytes` while preserving original bytes on
//! no-op exports.

mod design;
mod look;
mod name;

use crate::dispatch::EngineSession;
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use look::{format_shape, hash_look, hash_outline, look_of, Fills};
use maktab_protocol::web::frame::{Command, Meta, Op, Point, Viewport, Window};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::scene::{
    is_near_line, DeckSummary, SceneAngle, SceneFallbackReason, SceneOp, ScenePoint, SceneRect,
    SceneReply, SceneTarget, SlideDetail, SlideLayout, SlideShapeKind, SlideShapeSummary,
    SlideSummary, TextPlace, TextSide, TextStand, TextStyle, TypeJoin, MAX_DECK_SLIDES,
    MAX_LOSSES_BYTES, MAX_SCENE_NAME_BYTES, MAX_SLIDE_LONG_EDGE, MAX_SLIDE_NOTES_BYTES,
    MAX_SLIDE_TEXT_BYTES, MAX_SUMMARY_SHAPES,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use name::name_of;
use shara2e7_core::diagram::SmartArt;
use shara2e7_core::edit::{
    Anchor, DeckSession, ElementKind, Fit, KeptKind, ShapeKind, SlideAspect, SlideElement,
    SlideLayoutKind, TextAlign, TextFrame, TextParagraph, TextRun, Turn,
};
use shara2e7_core::loss;
use shara2e7_core::write::write_pptx_bytes;
use shara2e7_core::{preset_geometry, Box2, Deck};
use shara2e7_render::{render_cancellable, thumbnail, FontRegistry};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const DEFAULT_THUMB_EDGE: u32 = 192;
const IMPORT_RASTER_EDGE: u32 = 1280;
/// English Metric Units in one slide pixel, for the margins of a text.
const EMU_PER_PIXEL: f32 = 9525.0;
/// Points of the size a new text gets.
const NEW_TEXT_PT: f32 = 20.0;

enum Shara2e7Doc {
    Viewing {
        deck: Deck,
        slide_ids: Vec<u64>,
    },
    Editing {
        session: Box<DeckSession>,
        flattened: bool,
    },
}

/// Stateful Shara2e7 presentation session inside the dedicated `shara2e7` worker.
pub struct Shara2e7Session {
    format: LocalFormat,
    original_bytes: Vec<u8>,
    source_digest: [u8; 32],
    doc: Option<Shara2e7Doc>,
    active_slide: u64,
    rev: u32,
    dirty: bool,
    truncated: bool,
    registered_epoch: u32,
    /// The text the last edit typed, while its undo step can still take more typing.
    typing: Option<Typing>,
    /// The text the shell shows itself, because the caret is in it.
    text_open: Option<SceneTarget>,
    /// The slide that was too much work in the size it is shown in.
    smaller: Option<Smaller>,
    fills: Mutex<Fills>,
    clock: fn() -> u64,
    cancel: Arc<AtomicBool>,
}

fn no_clock() -> u64 {
    0
}

fn register_fonts(fonts: &FontStore, registered_epoch: &mut u32) {
    let epoch = fonts.epoch();
    if *registered_epoch == epoch && epoch > 0 {
        return;
    }
    let registry = FontRegistry::default();
    for face in fonts.engine_faces() {
        let _ = registry.register(
            face.family.name(),
            face.weight,
            face.italic,
            face.data,
            face.index,
        );
    }
    *registered_epoch = epoch;
}

fn to_layout(layout: SlideLayout) -> SlideLayoutKind {
    match layout {
        SlideLayout::Blank => SlideLayoutKind::Blank,
        SlideLayout::Title => SlideLayoutKind::Title,
        SlideLayout::TitleAndContent => SlideLayoutKind::TitleAndContent,
        SlideLayout::SectionHeader => SlideLayoutKind::SectionHeader,
        SlideLayout::TwoContent => SlideLayoutKind::TwoContent,
    }
}

fn to_shape_kind(kind: SlideShapeKind) -> ShapeKind {
    match kind {
        SlideShapeKind::TextBox => ShapeKind::TextBox,
        SlideShapeKind::Rect => ShapeKind::Rect,
        SlideShapeKind::RoundRect => ShapeKind::RoundRect,
        SlideShapeKind::Ellipse => ShapeKind::Ellipse,
        SlideShapeKind::Diamond => ShapeKind::Diamond,
        SlideShapeKind::Line => ShapeKind::Line,
        SlideShapeKind::Arrow => ShapeKind::Arrow,
    }
}

fn map_shara2e7_err(err: &impl core::fmt::Display) -> WebErrorCode {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("limit")
        || msg.contains("exceed")
        || msg.contains("budget")
        || msg.contains("oversized")
        || msg.contains("too many")
    {
        WebErrorCode::Limit
    } else if msg.contains("incomplete") || msg.contains("truncated") {
        WebErrorCode::UnsafeExport
    } else if msg.contains("not found")
        || msg.contains("out of range")
        || msg.contains("cannot delete")
    {
        WebErrorCode::Conflict
    } else if msg.contains("cancelled") {
        WebErrorCode::Cancelled
    } else {
        WebErrorCode::Unsupported
    }
}

/// How long nobody changed a slide before it is tried in its full size again.
const FULL_SIZE_PAUSE_MS: u64 = 5_000;

/// The size a slide could be drawn in, when the one asked for was too much work.
#[derive(Clone, Copy)]
struct Smaller {
    slide: u64,
    asked: u32,
    edge: u32,
    /// How much was on the slide then.
    items: usize,
    /// When it was last drawn.
    at: u64,
}

impl Smaller {
    /// The full size would be refused again, and finding that out can cost a whole drawing.
    fn still_holds(&self, slide: u64, asked: u32, items: usize, now: u64) -> bool {
        self.slide == slide
            && self.asked <= asked
            && self.items.abs_diff(items) <= self.items / 10
            && now.saturating_sub(self.at) < FULL_SIZE_PAUSE_MS
    }
}

/// Draw at `edge`. The engine refuses a picture that is too much work, and the work grows with
/// the size: a very full slide is then drawn smaller, as softer is better than not at all.
/// Tells the size of the last try too.
fn draw_within_limit<T>(
    edge: u32,
    mut draw: impl FnMut(u32) -> Result<T, WebErrorCode>,
) -> (u32, Result<T, WebErrorCode>) {
    let mut last = (edge, draw(edge));
    for smaller in [1280, 960] {
        if smaller < edge && matches!(last.1, Err(WebErrorCode::Limit)) {
            last = (smaller, draw(smaller));
        }
    }
    last
}

/// Draw a slide at `edge`, or right away in the smaller size that worked a moment ago.
fn draw_known<T>(
    smaller: &mut Option<Smaller>,
    clock: fn() -> u64,
    (slide, edge, items): (u64, u32, usize),
    is_thumb: bool,
    draw: impl FnMut(u32) -> Result<T, WebErrorCode>,
) -> Result<T, WebErrorCode> {
    if is_thumb {
        return draw_within_limit(edge, draw).1;
    }
    let known = smaller.filter(|old| old.still_holds(slide, edge, items, clock()));
    let (drawn, picture) = draw_within_limit(known.map_or(edge, |old| old.edge), draw);
    if picture.is_ok() {
        *smaller = (drawn < edge).then(|| Smaller {
            slide,
            asked: edge,
            edge: drawn,
            items: known.map_or(items, |old| old.items),
            at: clock(),
        });
    }
    picture
}

fn text_is_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn clip_utf8(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn paragraphs_plain_text(paragraphs: &[TextParagraph]) -> String {
    let mut out = String::new();
    for (idx, p) in paragraphs.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&p.plain_text());
    }
    out
}

/// The paragraphs of shape `shape` on slide `idx`.
fn shape_paragraphs(session: &DeckSession, idx: usize, shape: u64) -> Option<&[TextParagraph]> {
    match &session.slide(idx)?.element(shape)?.kind {
        ElementKind::Shape { paragraphs, .. } => Some(paragraphs),
        _ => None,
    }
}

/// Where `el` puts its text: the box for it, and the margins the box keeps on both sides.
/// A shape with a larger margin on one side gets a smaller box, turned with the shape.
///
/// Text that goes up or down lies in a box of its own, turned about the middle of the
/// margins. Text of a shape that is upside down is upside down too, and is not mirrored.
fn text_box(el: &SlideElement) -> Result<(SceneRect, ScenePoint, SceneAngle), WebErrorCode> {
    let [left, top, right, bottom] = el
        .text_frame
        .margins
        .map(|emu| (emu as f32 / EMU_PER_PIXEL).max(0.0));
    let turned = el.rotation_deg + if el.flip.down { 180.0 } else { 0.0 };
    let (lies, angle) = match el.text_frame.turn {
        Turn::Clockwise => (true, turned + 90.0),
        Turn::Counter => (true, turned - 90.0),
        Turn::None | Turn::Other => (false, turned),
    };
    let room = text_room(el);
    let mut inset = (left.min(right), top.min(bottom));
    let mut size = (room.w - (left - right).abs(), room.h - (top - bottom).abs());
    let mut middle = room.center();
    if size.0 <= 1.0 || size.1 <= 1.0 {
        size = (room.w, room.h);
    } else {
        middle.0 += (left - right) / 2.0;
        middle.1 += (top - bottom) / 2.0;
    }
    if lies {
        size = (size.1, size.0);
        inset = (inset.1, inset.0);
    }
    let bounds = if (room, size, middle) == (el.bounds, (room.w, room.h), room.center()) {
        // As it is in the file, without the rounding of the way there and back.
        room
    } else {
        let (x, y) = rotate_point(middle, el.bounds.center(), turned);
        Box2::new(x - size.0 / 2.0, y - size.1 / 2.0, size.0, size.1)
    };
    let bounds = SceneRect::new(bounds.x, bounds.y, bounds.w, bounds.h)?;
    Ok((
        bounds,
        ScenePoint::new(inset.0, inset.1)?,
        SceneAngle::new(angle)?,
    ))
}

/// The part of a shape that has room for text, before the shape is turned: a circle has
/// less than its box. Where a handle of the shape was pulled, this is the usual part.
fn text_room(el: &SlideElement) -> Box2 {
    let b = el.bounds;
    let ElementKind::Shape { shape, .. } = &el.kind else {
        return b;
    };
    let Some(ready) = shape.ready().filter(|ready| !ready.is_line()) else {
        return b;
    };
    if ready.id() == "rect" {
        return b;
    }
    let mut room = preset_geometry(ready.id(), b, &[])
        .map(|shape| shape.text_rect)
        .ok()
        .filter(|room| room.w >= 1.0 && room.h >= 1.0)
        .unwrap_or(b);
    if el.flip.across != el.flip.down {
        // The text is not mirrored, but its room is.
        room.x = 2.0 * b.center().0 - room.x - room.w;
    }
    room
}

/// How far from a line a press still means it, in page units.
const LINE_REACH: f32 = 6.0;

/// Set for an object drawn as a line between two corners of its box: `true` when it rises
/// from left to right. The engine draws every connector that way, bent ones too.
fn line_of(el: &SlideElement) -> Option<bool> {
    let falls = match &el.kind {
        ElementKind::Kept {
            what: KeptKind::Connector,
            ..
        } => true,
        ElementKind::Shape { shape, .. } => match shape.ready()?.id() {
            "line" | "straightConnector1" => true,
            "lineInv" => false,
            _ => return None,
        },
        _ => return None,
    };
    Some(falls == (el.flip.across != el.flip.down))
}

/// How text stands in its box. Typing can change it: a text shrinks to fit.
fn hash_frame(buf: &mut Vec<u8>, frame: &TextFrame) {
    for emu in frame.margins.into_iter().chain([frame.gap]) {
        buf.extend_from_slice(&emu.to_le_bytes());
    }
    let (fit, scale, less) = match frame.fit {
        Fit::Overflow => (0, 0, 0),
        Fit::Shrink { scale, less } => (1, scale, less),
        Fit::Grow => (2, 0, 0),
    };
    buf.extend_from_slice(&[
        fit,
        frame.anchor as u8,
        frame.turn as u8,
        frame.columns,
        u8::from(frame.wrap),
        u8::from(frame.columns_rtl),
    ]);
    buf.extend_from_slice(&scale.to_le_bytes());
    buf.extend_from_slice(&less.to_le_bytes());
}

/// The outline of a diagram and how it is laid out.
fn hash_diagram(buf: &mut Vec<u8>, art: &SmartArt) {
    buf.push(art.family() as u8);
    buf.push(u8::from(art.rtl));
    buf.extend_from_slice(&(art.nodes().len() as u32).to_le_bytes());
    for node in art.nodes() {
        buf.extend_from_slice(&(node.level as u32).to_le_bytes());
        buf.extend_from_slice(&(node.text.len() as u32).to_le_bytes());
        buf.extend_from_slice(node.text.as_bytes());
    }
}

/// The labels of a diagram, one after the other.
fn labels_of(art: &SmartArt) -> String {
    let labels: Vec<&str> = art.nodes().iter().map(|node| node.text.as_str()).collect();
    labels.join("\n")
}

/// `now` with its text typed into `text`. Every letter that stays keeps its style, and
/// every paragraph its alignment. A new direction turns the alignment with it.
fn retype(
    now: &[TextParagraph],
    text: &str,
    rtl: Option<bool>,
) -> Result<Vec<TextParagraph>, WebErrorCode> {
    let mut style: Option<TextRun> = now.iter().find_map(|p| p.runs.first()).cloned();
    let size = style.as_ref().map_or(NEW_TEXT_PT, |run| run.font_size);
    let base = rtl.unwrap_or_else(|| now.first().map_or_else(|| text_is_rtl(text), |p| p.rtl));
    let mut next =
        TextParagraph::reconcile(now, text, size, base).map_err(|e| map_shara2e7_err(&e))?;
    for p in &mut next {
        if rtl.is_some_and(|rtl| rtl != p.rtl) {
            p.rtl = !p.rtl;
            p.align = match p.align {
                TextAlign::Left => TextAlign::Right,
                TextAlign::Right => TextAlign::Left,
                other => other,
            };
        }
        // A line without letters keeps the style its first letter will have.
        if let Some(run) = p.runs.last() {
            style = Some(run.clone());
        } else if let Some(mut run) = style.clone() {
            run.text.clear();
            p.runs.push(run);
        }
    }
    Ok(next)
}

fn rotate_point(pt: (f32, f32), center: (f32, f32), deg: f32) -> (f32, f32) {
    let rad = deg.to_radians();
    let (s, c) = rad.sin_cos();
    let dx = pt.0 - center.0;
    let dy = pt.1 - center.1;
    (center.0 + dx * c - dy * s, center.1 + dx * s + dy * c)
}

/// Center-fit a premultiplied RGBA pixmap onto a `w × h` letterboxed premultiplied buffer.
fn letterbox_pixmap(src: &[u8], sw: u32, sh: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    // Dark neutral slate letterbox matching presentation stage (`#14161b` opaque).
    for px in out.as_chunks_mut::<4>().0 {
        *px = [20, 22, 27, 255];
    }
    if sw == 0 || sh == 0 || dst_w == 0 || dst_h == 0 {
        return out;
    }
    let scale = (dst_w as f32 / sw as f32).min(dst_h as f32 / sh as f32);
    let draw_w = ((sw as f32 * scale).round() as u32).clamp(1, dst_w);
    let draw_h = ((sh as f32 * scale).round() as u32).clamp(1, dst_h);
    let ox = (dst_w - draw_w) / 2;
    let oy = (dst_h - draw_h) / 2;
    for y in 0..draw_h {
        let sy = ((y as u64 * u64::from(sh)) / u64::from(draw_h)).min(u64::from(sh - 1)) as usize;
        let dy = (oy + y) as usize;
        for x in 0..draw_w {
            let sx =
                ((x as u64 * u64::from(sw)) / u64::from(draw_w)).min(u64::from(sw - 1)) as usize;
            let dx = (ox + x) as usize;
            let si = (sy * sw as usize + sx) * 4;
            let di = (dy * dst_w as usize + dx) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

/// The text the last edit typed.
struct Typing {
    place: TextPlace,
    /// It has an undo step, which more typing goes into.
    step: bool,
    /// The paragraphs before this run of typing, and the direction it gave them.
    before: Vec<TextParagraph>,
    rtl: Option<bool>,
}

impl Default for Shara2e7Session {
    fn default() -> Self {
        Self::new(no_clock)
    }
}

impl Shara2e7Session {
    /// A save in this format writes the file as it was opened, because nothing was changed.
    fn keeps_original(&self, format: LocalFormat) -> bool {
        !self.dirty && format == self.format && !self.original_bytes.is_empty()
    }

    pub fn new(clock: fn() -> u64) -> Self {
        Self {
            format: LocalFormat::Pptx,
            original_bytes: Vec::new(),
            source_digest: [0; 32],
            doc: None,
            active_slide: 0,
            rev: 0,
            dirty: false,
            truncated: false,
            registered_epoch: 0,
            typing: None,
            text_open: None,
            smaller: None,
            fills: Mutex::default(),
            clock,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"shara2e7-v3");
        buf.extend_from_slice(self.format.as_str().as_bytes());
        buf.extend_from_slice(&self.source_digest);
        match &self.doc {
            Some(Shara2e7Doc::Viewing { deck, slide_ids }) => {
                buf.push(1);
                buf.extend_from_slice(&(deck.len() as u32).to_le_bytes());
                for &id in slide_ids {
                    buf.extend_from_slice(&id.to_le_bytes());
                }
            }
            Some(Shara2e7Doc::Editing { session, flattened }) => {
                buf.push(2);
                buf.push(u8::from(*flattened));
                buf.extend_from_slice(&session.width().to_bits().to_le_bytes());
                buf.extend_from_slice(&session.height().to_bits().to_le_bytes());
                buf.extend_from_slice(&(session.slides().len() as u32).to_le_bytes());
                for slide in session.slides() {
                    buf.extend_from_slice(&slide.id.to_le_bytes());
                    buf.push(u8::from(slide.hidden));
                    buf.extend_from_slice(&slide.background);
                    buf.extend_from_slice(&(slide.notes.len() as u32).to_le_bytes());
                    buf.extend_from_slice(slide.notes.as_bytes());
                    buf.extend_from_slice(&(slide.elements.len() as u32).to_le_bytes());
                    for el in &slide.elements {
                        buf.extend_from_slice(&el.id.to_le_bytes());
                        buf.extend_from_slice(&el.bounds.x.to_bits().to_le_bytes());
                        buf.extend_from_slice(&el.bounds.y.to_bits().to_le_bytes());
                        buf.extend_from_slice(&el.bounds.w.to_bits().to_le_bytes());
                        buf.extend_from_slice(&el.bounds.h.to_bits().to_le_bytes());
                        buf.extend_from_slice(&el.rotation_deg.to_bits().to_le_bytes());
                        buf.push(u8::from(el.flip.across));
                        buf.push(u8::from(el.flip.down));
                        buf.extend_from_slice(&(el.groups.len() as u32).to_le_bytes());
                        for group in &el.groups {
                            buf.extend_from_slice(&group.to_le_bytes());
                        }
                        hash_frame(&mut buf, &el.text_frame);
                        hash_look(&mut buf, el);
                        match &el.kind {
                            ElementKind::Chart(chart) => {
                                buf.push(5);
                                buf.push(chart.kind as u8);
                                buf.push(
                                    u8::from(chart.legend)
                                        | (u8::from(chart.rtl) << 1)
                                        | (u8::from(chart.labels) << 2)
                                        | (u8::from(chart.stacked) << 3)
                                        | (u8::from(chart.percent) << 4),
                                );
                                buf.extend_from_slice(&(chart.title.len() as u32).to_le_bytes());
                                buf.extend_from_slice(chart.title.as_bytes());
                                for axis in &chart.axes {
                                    buf.extend_from_slice(&(axis.len() as u32).to_le_bytes());
                                    buf.extend_from_slice(axis.as_bytes());
                                }
                                buf.extend_from_slice(
                                    &(chart.categories.len() as u32).to_le_bytes(),
                                );
                                for cat in &chart.categories {
                                    buf.extend_from_slice(&(cat.len() as u32).to_le_bytes());
                                    buf.extend_from_slice(cat.as_bytes());
                                }
                                buf.extend_from_slice(&(chart.series.len() as u32).to_le_bytes());
                                for s in &chart.series {
                                    buf.extend_from_slice(&(s.name.len() as u32).to_le_bytes());
                                    buf.extend_from_slice(s.name.as_bytes());
                                    buf.extend_from_slice(&s.color);
                                    buf.extend_from_slice(&(s.values.len() as u32).to_le_bytes());
                                    for v in &s.values {
                                        buf.extend_from_slice(&v.to_bits().to_le_bytes());
                                    }
                                }
                                buf.extend_from_slice(&(chart.slices.len() as u32).to_le_bytes());
                                for c in &chart.slices {
                                    buf.extend_from_slice(c);
                                }
                            }
                            ElementKind::SmartArt(art) => {
                                buf.push(6);
                                hash_diagram(&mut buf, art);
                            }
                            ElementKind::Shape { paragraphs, .. } => {
                                buf.push(1);
                                buf.extend_from_slice(&(paragraphs.len() as u32).to_le_bytes());
                                for p in paragraphs {
                                    buf.push(u8::from(p.rtl));
                                    buf.push(u8::from(p.list.shows()));
                                    buf.push(p.list.level());
                                    let txt = p.plain_text();
                                    buf.extend_from_slice(&(txt.len() as u32).to_le_bytes());
                                    buf.extend_from_slice(txt.as_bytes());
                                }
                            }
                            ElementKind::Table { rtl, rows, .. } => {
                                buf.push(2);
                                buf.push(u8::from(*rtl));
                                buf.extend_from_slice(&(rows.len() as u32).to_le_bytes());
                            }
                            ElementKind::Image { alt, bytes, .. } => {
                                buf.push(3);
                                buf.extend_from_slice(&(alt.len() as u32).to_le_bytes());
                                buf.extend_from_slice(alt.as_bytes());
                                buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
                            }
                            ElementKind::Kept {
                                what,
                                name,
                                hidden,
                                stroke,
                            } => {
                                buf.push(4);
                                hash_outline(&mut buf, *stroke);
                                buf.push(*what as u8);
                                buf.push(u8::from(*hidden));
                                buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
                                buf.extend_from_slice(name.as_bytes());
                            }
                        }
                    }
                }
            }
            None => buf.push(0),
        }
        sha256(&buf)
    }

    /// Let the engine draw with `fonts`. A slide laid out before they were there has no
    /// letters and counts as incomplete, which would keep the deck from being edited, so
    /// it is laid out again.
    fn use_fonts(&mut self, fonts: &FontStore) {
        let before = self.registered_epoch;
        register_fonts(fonts, &mut self.registered_epoch);
        if before != self.registered_epoch {
            if let Some(Shara2e7Doc::Viewing { deck, .. }) = &self.doc {
                deck.reset_font_cache();
            }
        }
    }

    /// Apply `op`. `typing` is what the edit before it typed.
    fn edit(
        &mut self,
        op: &Op,
        fonts: &FontStore,
        typing: Option<&Typing>,
    ) -> Result<Patch, WebErrorCode> {
        let started = (self.clock)();
        self.use_fonts(fonts);

        // Handle explicit transition from Viewing to Editing (`BeginDeckEdit`).
        if let Command::SceneOp(SceneOp::BeginDeckEdit) = &op.command {
            let Some(doc) = self.doc.as_ref() else {
                return Err(WebErrorCode::Conflict);
            };
            if let Shara2e7Doc::Viewing { deck, .. } = doc {
                if self.truncated || deck.any_truncated() {
                    return Err(WebErrorCode::UnsafeExport);
                }
                let cancel = Arc::clone(&self.cancel);
                let (session, flattened) = DeckSession::import(deck, move |slide| {
                    let pix = render_cancellable(slide, IMPORT_RASTER_EDGE, &|| {
                        cancel.load(Ordering::Relaxed)
                    })?;
                    Ok(pix.encode_png()?)
                })
                .map_err(|e| map_shara2e7_err(&e))?;
                let active_idx = self
                    .slide_index_by_id(self.active_slide)
                    .unwrap_or(0)
                    .min(session.slide_count().saturating_sub(1));
                self.active_slide = session.slide(active_idx).map_or(0, |s| s.id);
                self.fills = Mutex::default();
                self.doc = Some(Shara2e7Doc::Editing {
                    session: Box::new(session),
                    flattened,
                });
                self.rev = self.rev.saturating_add(1);
                tracing::info!(
                    name: "scene.commit",
                    engine = WebEngine::Shara2e7.as_str(),
                    action = "begin_edit",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    fallback_reason = if flattened {
                        SceneFallbackReason::Flattened.as_str()
                    } else {
                        SceneFallbackReason::None.as_str()
                    },
                    outcome = "ok",
                    "deck edit session started"
                );
                return self.build_semantic_patch(Window {
                    start: 0,
                    len: MAX_PATCH_NODES as u32,
                });
            } else {
                // Already in editing mode: idempotent no-op.
                self.rev = self.rev.saturating_add(1);
                return self.build_semantic_patch(Window {
                    start: 0,
                    len: MAX_PATCH_NODES as u32,
                });
            }
        }

        // For any mutation, require an active Editing session (never silently import).
        let Some(Shara2e7Doc::Editing { session, .. }) = self.doc.as_mut() else {
            return Err(WebErrorCode::Permission);
        };

        let resolve_slide = |session: &DeckSession, slide_id: u64| -> Result<usize, WebErrorCode> {
            session
                .slides()
                .iter()
                .position(|s| s.id == slide_id)
                .ok_or(WebErrorCode::Conflict)
        };

        let (action_name, focus_id) = match &op.command {
            Command::Scene(legacy) => {
                let idx = session
                    .slides()
                    .iter()
                    .position(|s| s.id == self.active_slide)
                    .unwrap_or(0);
                let target_el = session
                    .slide(idx)
                    .and_then(|s| s.element(legacy.node).or_else(|| s.elements.first()))
                    .map(|el| el.id)
                    .ok_or(WebErrorCode::Conflict)?;
                session
                    .move_element(idx, target_el, legacy.dx as f32, legacy.dy as f32)
                    .map_err(|e| map_shara2e7_err(&e))?;
                ("move", Some(target_el))
            }
            Command::SceneOp(scene_op) => {
                let name = scene_op.action_name();
                let focus = match scene_op {
                    SceneOp::AddSlide {
                        after_slide,
                        layout,
                        rtl,
                    } => {
                        let after_idx = match after_slide {
                            Some(sid) => Some(resolve_slide(session, *sid)?),
                            None => None,
                        };
                        let new_idx = session
                            .add_slide(after_idx, to_layout(*layout), *rtl)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        let new_id = session.slide(new_idx).map_or(0, |s| s.id);
                        self.active_slide = new_id;
                        Some(new_id)
                    }
                    SceneOp::DuplicateSlide { slide } => {
                        let idx = resolve_slide(session, *slide)?;
                        let new_idx = session
                            .duplicate_slide(idx)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        let new_id = session.slide(new_idx).map_or(0, |s| s.id);
                        self.active_slide = new_id;
                        Some(new_id)
                    }
                    SceneOp::DeleteSlide { slide } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .delete_slide(idx)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        let next_idx = idx.min(session.slide_count().saturating_sub(1));
                        let next_id = session.slide(next_idx).map_or(0, |s| s.id);
                        if self.active_slide == *slide {
                            self.active_slide = next_id;
                        }
                        Some(next_id)
                    }
                    SceneOp::MoveSlide { slide, to_index } => {
                        let from = resolve_slide(session, *slide)?;
                        let to = *to_index as usize;
                        if to >= session.slide_count() {
                            return Err(WebErrorCode::Conflict);
                        }
                        session
                            .move_slide(from, to)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*slide)
                    }
                    SceneOp::SetSlideHidden { slide, hidden } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .set_slide_hidden(idx, *hidden)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*slide)
                    }
                    SceneOp::AddSlideShape {
                        slide,
                        kind,
                        bounds,
                        text,
                        rtl,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        let kind = ElementKind::Shape {
                            shape: to_shape_kind(*kind),
                            fill: if *kind == SlideShapeKind::TextBox {
                                None
                            } else {
                                Some([218, 232, 252, 255])
                            },
                            stroke: if *kind == SlideShapeKind::TextBox {
                                None
                            } else {
                                Some(([28, 32, 38, 255], 1.5))
                            },
                            paragraphs: vec![TextParagraph::plain(text.clone(), 20.0, *rtl)],
                        };
                        let id = session
                            .add_element(
                                idx,
                                Box2::new(bounds.x(), bounds.y(), bounds.w(), bounds.h()),
                                kind,
                            )
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(id)
                    }
                    SceneOp::Move {
                        target: SceneTarget::Shape { slide, shape },
                        delta,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .move_element(idx, *shape, delta.dx(), delta.dy())
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*shape)
                    }
                    SceneOp::Resize {
                        target: SceneTarget::Shape { slide, shape },
                        bounds,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        let before = session.revision();
                        session
                            .resize_element(
                                idx,
                                *shape,
                                Box2::new(bounds.x(), bounds.y(), bounds.w(), bounds.h()),
                            )
                            .map_err(|e| map_shara2e7_err(&e))?;
                        if session.revision() == before {
                            // A box as high as its text takes no other height, and the
                            // engine made no step of it. Undo is for what was done last,
                            // so it gets one: to the size it has.
                            let now = session
                                .slide(idx)
                                .and_then(|s| s.element(*shape))
                                .map(|el| el.bounds)
                                .ok_or(WebErrorCode::Conflict)?;
                            session
                                .resize_element(idx, *shape, now)
                                .map_err(|e| map_shara2e7_err(&e))?;
                        }
                        Some(*shape)
                    }
                    SceneOp::Rotate {
                        target: SceneTarget::Shape { slide, shape },
                        angle,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .rotate_element(idx, *shape, angle.degrees())
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*shape)
                    }
                    SceneOp::Label {
                        target: SceneTarget::Shape { slide, shape },
                        text,
                        rtl,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        let (existing, default_size, default_rtl) = {
                            let el = session
                                .slide(idx)
                                .and_then(|s| s.element(*shape))
                                .ok_or(WebErrorCode::Conflict)?;
                            match &el.kind {
                                ElementKind::Shape { paragraphs, .. } => {
                                    let sz = paragraphs
                                        .first()
                                        .and_then(|p| p.runs.first())
                                        .map_or(20.0, |r| r.font_size);
                                    let r = rtl.unwrap_or_else(|| {
                                        paragraphs
                                            .first()
                                            .map_or_else(|| text_is_rtl(text), |p| p.rtl)
                                    });
                                    (paragraphs.clone(), sz, r)
                                }
                                _ => return Err(WebErrorCode::Unsupported),
                            }
                        };
                        let mut reconciled =
                            TextParagraph::reconcile(&existing, text, default_size, default_rtl)
                                .map_err(|e| map_shara2e7_err(&e))?;
                        if let Some(force_rtl) = rtl {
                            for p in &mut reconciled {
                                p.rtl = *force_rtl;
                            }
                        }
                        session
                            .set_shape_paragraphs(idx, *shape, reconciled)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*shape)
                    }
                    SceneOp::Format {
                        target: SceneTarget::Shape { slide, shape },
                        change,
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        format_shape(session, idx, *shape, change, NEW_TEXT_PT)?;
                        Some(*shape)
                    }
                    SceneOp::Type(edit) => {
                        // Typing goes on in the undo step it started: that step is taken
                        // back first, so one Undo later brings the old text back whole.
                        let typing = typing
                            .filter(|now| edit.join != TypeJoin::New && now.place == edit.place);
                        let joins = typing.is_some_and(|now| now.step);
                        let mut run = Typing {
                            place: edit.place,
                            step: false,
                            before: Vec::new(),
                            rtl: edit.rtl,
                        };
                        let (step, id) = match edit.place {
                            TextPlace::On(SceneTarget::Shape { slide, shape }) => {
                                let idx = resolve_slide(session, slide)?;
                                let now = shape_paragraphs(session, idx, shape)
                                    .ok_or(WebErrorCode::Conflict)?;
                                let text = edit.apply(&paragraphs_plain_text(now))?;
                                // A run is always written into the text before it, so
                                // that it ends the same however many edits it took.
                                match typing.filter(|_| edit.join == TypeJoin::Run) {
                                    Some(on) => {
                                        run.before.clone_from(&on.before);
                                        run.rtl = edit.rtl.or(on.rtl);
                                    }
                                    None => run.before = now.to_vec(),
                                }
                                let next = retype(&run.before, &text, run.rtl)?;
                                let undone = joins && session.undo();
                                let step = shape_paragraphs(session, idx, shape)
                                    .is_none_or(|old| old != next.as_slice());
                                if step {
                                    if let Err(e) = session.set_shape_paragraphs(idx, shape, next) {
                                        if undone {
                                            session.redo();
                                        }
                                        return Err(map_shara2e7_err(&e));
                                    }
                                }
                                (step, shape)
                            }
                            TextPlace::Notes(slide) => {
                                let idx = resolve_slide(session, slide)?;
                                let next = edit.apply(&session.slides()[idx].notes)?;
                                let undone = joins && session.undo();
                                let step = session.slides()[idx].notes != next;
                                if let Err(e) = session.set_slide_notes(idx, next) {
                                    if undone {
                                        session.redo();
                                    }
                                    return Err(map_shara2e7_err(&e));
                                }
                                (step, slide)
                            }
                            TextPlace::On(_) => return Err(WebErrorCode::Unsupported),
                        };
                        self.typing = Some(Typing { step, ..run });
                        Some(id)
                    }
                    SceneOp::DeleteTarget {
                        target: SceneTarget::Shape { slide, shape },
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .delete_element(idx, *shape)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*slide)
                    }
                    SceneOp::BringToFront {
                        target: SceneTarget::Shape { slide, shape },
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .bring_to_front(idx, *shape)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*shape)
                    }
                    SceneOp::SendToBack {
                        target: SceneTarget::Shape { slide, shape },
                    } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .send_to_back(idx, *shape)
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*shape)
                    }
                    SceneOp::Notes { slide, text } => {
                        let idx = resolve_slide(session, *slide)?;
                        session
                            .set_slide_notes(idx, text.clone())
                            .map_err(|e| map_shara2e7_err(&e))?;
                        Some(*slide)
                    }
                    SceneOp::Undo => {
                        if !session.undo() {
                            return Err(WebErrorCode::Conflict);
                        }
                        if session.slides().iter().all(|s| s.id != self.active_slide) {
                            self.active_slide = session.slide(0).map_or(0, |s| s.id);
                        }
                        Some(self.active_slide)
                    }
                    SceneOp::Redo => {
                        if !session.redo() {
                            return Err(WebErrorCode::Conflict);
                        }
                        if session.slides().iter().all(|s| s.id != self.active_slide) {
                            self.active_slide = session.slide(0).map_or(0, |s| s.id);
                        }
                        Some(self.active_slide)
                    }
                    _ => return Err(WebErrorCode::Unsupported),
                };
                (name, focus)
            }
            Command::Studio(edit) => (edit.scene_action(), design::apply(session, edit)?),
            _ => return Err(WebErrorCode::Unsupported),
        };

        // A picture and a cleared fill both have no colour. Editing the fill
        // or restoring it from history can therefore reuse a stale cache key.
        if matches!(
            &op.command,
            Command::SceneOp(
                SceneOp::Format {
                    change: maktab_protocol::web::look::LookChange::Fill(_),
                    ..
                } | SceneOp::Undo
                    | SceneOp::Redo
            ) | Command::Studio(_)
        ) {
            self.fills = Mutex::default();
        }
        self.rev = self.rev.saturating_add(match &op.command {
            Command::SceneOp(op) => op.steps(),
            _ => 1,
        });
        self.dirty = match &self.doc {
            Some(Shara2e7Doc::Editing { session, .. }) => session.is_dirty(),
            _ => false,
        };
        tracing::info!(
            name: "scene.commit",
            engine = WebEngine::Shara2e7.as_str(),
            action = action_name,
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            outcome = "ok",
            "deck mutation committed"
        );
        let mut patch = self.build_semantic_patch(Window {
            start: 0,
            len: MAX_PATCH_NODES as u32,
        })?;
        patch.focus = focus_id;
        Ok(patch)
    }

    fn slide_index_by_id(&self, slide_id: u64) -> Option<usize> {
        match self.doc.as_ref()? {
            Shara2e7Doc::Viewing { slide_ids, .. } => {
                slide_ids.iter().position(|&id| id == slide_id)
            }
            Shara2e7Doc::Editing { session, .. } => {
                session.slides().iter().position(|s| s.id == slide_id)
            }
        }
    }

    fn meta(&self) -> Result<Meta, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        let (blocks, editable, rtl) = match doc {
            Shara2e7Doc::Viewing { deck, .. } => {
                let rtl = deck
                    .slide(0)
                    .is_some_and(|s| s.paragraphs.iter().any(|p| text_is_rtl(&p.text)));
                (
                    deck.len().min(u32::MAX as usize) as u32,
                    !self.truncated,
                    rtl,
                )
            }
            Shara2e7Doc::Editing { session, .. } => {
                let rtl = session.slide(0).is_some_and(|s| {
                    s.elements.iter().any(|el| match &el.kind {
                        ElementKind::Shape { paragraphs, .. } => paragraphs
                            .iter()
                            .any(|p| p.rtl || text_is_rtl(&p.plain_text())),
                        _ => false,
                    })
                });
                (
                    session.slide_count().min(u32::MAX as usize) as u32,
                    true,
                    rtl,
                )
            }
        };
        Ok(Meta {
            format: self.format,
            blocks,
            editable,
            rtl,
            across: [0; 4],
            fingerprint: self.fingerprint(),
        })
    }

    fn summary(&self) -> Result<DeckSummary, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        match doc {
            Shara2e7Doc::Viewing { deck, slide_ids } => {
                let (w, h) = deck
                    .slide(0)
                    .map_or((960.0, 540.0), |s| (s.page.width, s.page.height));
                let mut slides = Vec::new();
                for (idx, &id) in slide_ids.iter().take(MAX_DECK_SLIDES).enumerate() {
                    let s = deck.slide(idx);
                    let title = s
                        .as_ref()
                        .and_then(|sl| sl.paragraphs.first().map(|p| p.text.as_str()))
                        .unwrap_or("");
                    let has_notes = s.as_ref().is_some_and(|sl| !sl.notes.is_empty());
                    slides.push(SlideSummary {
                        id,
                        index: idx as u32,
                        hidden: deck.is_hidden(idx),
                        title: clip_utf8(title, MAX_SCENE_NAME_BYTES),
                        rtl: text_is_rtl(title),
                        has_notes,
                        shape_count: 0,
                    });
                }
                Ok(DeckSummary {
                    rev: self.rev,
                    format: self.format,
                    editing: false,
                    flattened: false,
                    truncated: self.truncated || deck.any_truncated(),
                    simplified_conversion: self.format == LocalFormat::Odp,
                    can_undo: false,
                    can_redo: false,
                    dirty: false,
                    width_bits: w.max(1.0).to_bits(),
                    height_bits: h.max(1.0).to_bits(),
                    slides,
                })
            }
            Shara2e7Doc::Editing { session, flattened } => {
                let mut slides = Vec::new();
                for (idx, slide) in session.slides().iter().take(MAX_DECK_SLIDES).enumerate() {
                    let mut title = String::new();
                    let mut slide_rtl = false;
                    for el in &slide.elements {
                        if let ElementKind::Shape { paragraphs, .. } = &el.kind {
                            let txt = paragraphs_plain_text(paragraphs);
                            if !txt.trim().is_empty() {
                                title = clip_utf8(
                                    txt.lines().next().unwrap_or(""),
                                    MAX_SCENE_NAME_BYTES,
                                );
                                slide_rtl = paragraphs
                                    .first()
                                    .map_or_else(|| text_is_rtl(&txt), |p| p.rtl);
                                break;
                            }
                        }
                    }
                    slides.push(SlideSummary {
                        id: slide.id,
                        index: idx as u32,
                        hidden: slide.hidden,
                        title,
                        rtl: slide_rtl,
                        has_notes: !slide.notes.is_empty(),
                        shape_count: slide.elements.len().min(u32::MAX as usize) as u32,
                    });
                }
                Ok(DeckSummary {
                    rev: self.rev,
                    format: self.format,
                    editing: true,
                    flattened: *flattened,
                    truncated: self.truncated,
                    simplified_conversion: *flattened || self.format == LocalFormat::Odp,
                    can_undo: session.can_undo(),
                    can_redo: session.can_redo(),
                    dirty: self.dirty,
                    width_bits: session.width().max(1.0).to_bits(),
                    height_bits: session.height().max(1.0).to_bits(),
                    slides,
                })
            }
        }
    }

    fn slide_detail(&self, slide_id: u64) -> Result<SlideDetail, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        match doc {
            Shara2e7Doc::Viewing { deck, slide_ids } => {
                let idx = slide_ids
                    .iter()
                    .position(|&id| id == slide_id)
                    .ok_or(WebErrorCode::Conflict)?;
                let sl = deck.slide(idx).ok_or(WebErrorCode::Conflict)?;
                let title = sl.paragraphs.first().map(|p| p.text.as_str()).unwrap_or("");
                if sl.notes.len() > MAX_SLIDE_NOTES_BYTES {
                    return Err(WebErrorCode::Limit);
                }
                Ok(SlideDetail {
                    id: slide_id,
                    index: idx as u32,
                    hidden: deck.is_hidden(idx),
                    title: clip_utf8(title, MAX_SCENE_NAME_BYTES),
                    rtl: text_is_rtl(title),
                    notes: sl.notes.clone(),
                    shapes: Vec::new(),
                })
            }
            Shara2e7Doc::Editing { session, .. } => {
                let idx = session
                    .slides()
                    .iter()
                    .position(|s| s.id == slide_id)
                    .ok_or(WebErrorCode::Conflict)?;
                let mut fills = self.fills.lock().unwrap_or_else(PoisonError::into_inner);
                // Without an answer only the word for a picture or a gradient is missing.
                let _ = fills.look_up(session, idx, MAX_SUMMARY_SHAPES);
                let slide = &session.slides()[idx];
                if slide.notes.len() > MAX_SLIDE_NOTES_BYTES {
                    return Err(WebErrorCode::Limit);
                }
                let mut title = String::new();
                let mut slide_rtl = false;
                let mut shapes = Vec::new();
                for el in slide.elements.iter().take(MAX_SUMMARY_SHAPES) {
                    let (text, rtl, editable) = match &el.kind {
                        ElementKind::Shape { paragraphs, .. } => {
                            let txt = paragraphs_plain_text(paragraphs);
                            if txt.len() > MAX_SLIDE_TEXT_BYTES {
                                return Err(WebErrorCode::Limit);
                            }
                            let is_rtl = paragraphs
                                .first()
                                .map_or_else(|| text_is_rtl(&txt), |p| p.rtl);
                            if title.is_empty() && !txt.trim().is_empty() {
                                title = clip_utf8(
                                    txt.lines().next().unwrap_or(""),
                                    MAX_SCENE_NAME_BYTES,
                                );
                                slide_rtl = is_rtl;
                            }
                            (txt, is_rtl, true)
                        }
                        // A chart, a video and the like move as a whole.
                        ElementKind::Chart(chart) => (
                            clip_utf8(&chart.title, MAX_SCENE_NAME_BYTES),
                            chart.rtl,
                            false,
                        ),
                        ElementKind::SmartArt(art) => (
                            clip_utf8(&labels_of(art), MAX_SCENE_NAME_BYTES),
                            art.rtl,
                            false,
                        ),
                        ElementKind::Image { alt: name, .. } | ElementKind::Kept { name, .. } => {
                            (clip_utf8(name, MAX_SCENE_NAME_BYTES), false, false)
                        }
                        ElementKind::Table { rtl, .. } => (String::new(), *rtl, false),
                    };
                    shapes.push(SlideShapeSummary {
                        id: el.id,
                        name: text.trim().is_empty().then(|| name_of(el)),
                        bounds: SceneRect::new(el.bounds.x, el.bounds.y, el.bounds.w, el.bounds.h)?,
                        angle: SceneAngle::new(el.rotation_deg)?,
                        text,
                        rtl,
                        editable,
                        line: line_of(el),
                        look: look_of(el, NEW_TEXT_PT, &fills),
                    });
                }
                Ok(SlideDetail {
                    id: slide.id,
                    index: idx as u32,
                    hidden: slide.hidden,
                    title,
                    rtl: slide_rtl,
                    notes: slide.notes.clone(),
                    shapes,
                })
            }
        }
    }

    fn render_slide_pixmap(
        &mut self,
        slide_id: u64,
        long_edge: u32,
        is_thumb: bool,
        fonts: &FontStore,
    ) -> Result<shara2e7_render::Pixmap, WebErrorCode> {
        self.use_fonts(fonts);

        let idx = self
            .slide_index_by_id(slide_id)
            .ok_or(WebErrorCode::Conflict)?;
        let edge = long_edge.clamp(16, MAX_SLIDE_LONG_EDGE);
        let cancel = Arc::clone(&self.cancel);

        match self.doc.as_ref().ok_or(WebErrorCode::Conflict)? {
            Shara2e7Doc::Viewing { deck, .. } => {
                let slide = deck.slide(idx).ok_or(WebErrorCode::Conflict)?;
                if slide.truncated {
                    self.truncated = true;
                }
                if is_thumb && edge <= DEFAULT_THUMB_EDGE {
                    thumbnail(&slide).map_err(|e| map_shara2e7_err(&e))
                } else {
                    draw_known(
                        &mut self.smaller,
                        self.clock,
                        (slide_id, edge, slide.page.items.len()),
                        is_thumb,
                        |edge| {
                            render_cancellable(&slide, edge, &|| cancel.load(Ordering::Relaxed))
                                .map_err(|e| map_shara2e7_err(&e))
                        },
                    )
                }
            }
            Shara2e7Doc::Editing { session, .. } => {
                let mut single = session
                    .single_slide(idx)
                    .map_err(|e| map_shara2e7_err(&e))?;
                if let Some(SceneTarget::Shape { slide, shape }) = self.text_open {
                    if !is_thumb && slide == slide_id {
                        // The shell shows this text. A shape that is gone has none. A box
                        // that is as high as its text keeps its height without it.
                        let _ = single.set_text_frame(0, &[shape], |f| f.fit = Fit::Overflow);
                        let _ = single.set_shape_paragraphs(0, shape, Vec::new());
                    }
                }
                let deck = single.to_deck().map_err(|e| map_shara2e7_err(&e))?;
                let slide = deck.slide(0).ok_or(WebErrorCode::Conflict)?;
                if is_thumb && edge <= DEFAULT_THUMB_EDGE {
                    thumbnail(&slide).map_err(|e| map_shara2e7_err(&e))
                } else {
                    draw_known(
                        &mut self.smaller,
                        self.clock,
                        (slide_id, edge, slide.page.items.len()),
                        is_thumb,
                        |edge| {
                            render_cancellable(&slide, edge, &|| cancel.load(Ordering::Relaxed))
                                .map_err(|e| map_shara2e7_err(&e))
                        },
                    )
                }
            }
        }
    }

    fn build_semantic_patch(&self, window: Window) -> Result<Patch, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        let fp = self.fingerprint();
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let mut nodes = Vec::new();
        // Project only visible slide titles/shapes — NEVER private speaker notes!
        match doc {
            Shara2e7Doc::Viewing { deck, slide_ids } => {
                for (idx, &id) in slide_ids.iter().enumerate() {
                    let text = deck
                        .slide(idx)
                        .map(|s| {
                            s.paragraphs
                                .iter()
                                .map(|p| p.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    nodes.push(Node {
                        id,
                        role: Role::Slide,
                        rtl: text_is_rtl(&text),
                        text: clip_utf8(&text, MAX_NODE_TEXT_BYTES),
                    });
                }
            }
            Shara2e7Doc::Editing { session, .. } => {
                for slide in session.slides() {
                    let mut parts = Vec::new();
                    let mut rtl = false;
                    for el in &slide.elements {
                        if let ElementKind::Shape { paragraphs, .. } = &el.kind {
                            let t = paragraphs_plain_text(paragraphs);
                            if !t.trim().is_empty() {
                                if parts.is_empty() {
                                    rtl = paragraphs
                                        .first()
                                        .map_or_else(|| text_is_rtl(&t), |p| p.rtl);
                                }
                                parts.push(t);
                            }
                        }
                    }
                    let text = parts.join("\n");
                    nodes.push(Node {
                        id: slide.id,
                        role: Role::Slide,
                        rtl,
                        text: clip_utf8(&text, MAX_NODE_TEXT_BYTES),
                    });
                }
            }
        }
        let total = nodes.len();
        let upserts: Vec<Node> = nodes.into_iter().skip(start).take(len).collect();
        let status = if start.saturating_add(len) < total || self.truncated {
            PatchStatus::Partial
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: self.rev,
            view: 0,
            fingerprint: fp,
            upserts,
            removed: Vec::new(),
            focus: Some(self.active_slide),
            status,
        })
    }
}

impl EngineSession for Shara2e7Session {
    fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    fn cancel_work(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn reset_cancel(&mut self) {
        self.cancel.store(false, Ordering::SeqCst);
    }

    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode> {
        let started = (self.clock)();
        self.cancel.store(false, Ordering::SeqCst);
        if format.engine() != WebEngine::Shara2e7 {
            return Err(WebErrorCode::Unsupported);
        }
        if bytes.len() > WebEngine::Shara2e7.max_file_bytes() as usize {
            return Err(WebErrorCode::Limit);
        }

        self.format = format;
        self.original_bytes = bytes.to_vec();
        self.source_digest = sha256(bytes);
        self.rev = 0;
        self.dirty = false;
        self.truncated = false;

        match shara2e7_core::open(bytes) {
            Ok(deck) => {
                let truncated = deck.any_truncated();
                let slide_ids: Vec<u64> = (1..=deck.len() as u64).collect();
                self.active_slide = slide_ids.first().copied().unwrap_or(0);
                self.truncated = truncated;
                self.doc = Some(Shara2e7Doc::Viewing { deck, slide_ids });
                tracing::info!(
                    name: "scene.open",
                    engine = WebEngine::Shara2e7.as_str(),
                    action = "open",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    fallback_reason = if truncated {
                        SceneFallbackReason::PartialRender.as_str()
                    } else {
                        SceneFallbackReason::None.as_str()
                    },
                    outcome = "ok",
                    "presentation opened"
                );
                self.meta()
            }
            Err(err) => {
                let code = map_shara2e7_err(&err);
                self.doc = None;
                tracing::warn!(
                    name: "scene.open",
                    engine = WebEngine::Shara2e7.as_str(),
                    action = "open",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "failed",
                    code = code.as_str(),
                    "presentation open failed"
                );
                Err(code)
            }
        }
    }

    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        if !matches!(format, LocalFormat::Pptx | LocalFormat::Odp) {
            return Err(WebErrorCode::Unsupported);
        }
        let mut meta = self.create(rtl)?;
        self.format = format;
        meta.format = format;
        Ok(meta)
    }

    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode> {
        let started = (self.clock)();
        self.cancel.store(false, Ordering::SeqCst);
        let session =
            DeckSession::new_with_layout(SlideAspect::Widescreen16x9, SlideLayoutKind::Title, rtl)
                .map_err(|e| map_shara2e7_err(&e))?;
        self.format = LocalFormat::Pptx;
        self.original_bytes.clear();
        self.source_digest = [0; 32];
        self.active_slide = session.slide(0).map_or(0, |s| s.id);
        self.rev = 0;
        self.dirty = false;
        self.truncated = false;
        self.fills = Mutex::default();
        self.doc = Some(Shara2e7Doc::Editing {
            session: Box::new(session),
            flattened: false,
        });
        tracing::info!(
            name: "scene.open",
            engine = WebEngine::Shara2e7.as_str(),
            action = "new",
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            fallback_reason = SceneFallbackReason::None.as_str(),
            outcome = "ok",
            "blank presentation created"
        );
        self.meta()
    }

    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let typing = self.typing.take();
        let done = self.edit(op, fonts, typing.as_ref());
        if done.is_err() {
            // A refused edit changed nothing, so typing goes on as before it.
            self.typing = typing;
        }
        done
    }

    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let _ = checked_len(view.w, view.h, limits.max_surface_px)?;
        let slide_id = self.active_slide;
        let long_edge = view.w.max(view.h).clamp(64, MAX_SLIDE_LONG_EDGE);
        let pix = self.render_slide_pixmap(slide_id, long_edge, false, fonts)?;
        let data = letterbox_pixmap(pix.data(), pix.width(), pix.height(), view.w, view.h);
        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            premultiplied: true,
            partial: self.truncated,
            data,
        })
    }

    fn describe(&self, window: Window, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        self.build_semantic_patch(window)
    }

    fn hit(&self, point: Point, _fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let target = self.scene_hit_test(
            self.active_slide,
            ScenePoint::new(point.x as f32, point.y as f32)?,
        )?;
        let id = target.map_or(0, |t| t.semantic_id().min(u32::MAX as u64) as u32);
        let tp = TextPoint {
            block: id,
            byte: 0,
            affinity: Affinity::Downstream,
        };
        Ok(Selection {
            anchor: tp,
            focus: tp,
        })
    }

    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode> {
        let started = (self.clock)();
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        // Preserve unchanged original bytes byte-for-byte on no-op exports.
        if self.keeps_original(format) {
            tracing::info!(
                name: "scene.export",
                engine = WebEngine::Shara2e7.as_str(),
                action = "export_pptx",
                duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                fallback_reason = SceneFallbackReason::None.as_str(),
                outcome = "ok",
                "unchanged original deck exported"
            );
            return Ok(self.original_bytes.clone());
        }
        if !matches!(format, LocalFormat::Pptx | LocalFormat::Odp) || self.truncated {
            return Err(WebErrorCode::UnsafeExport);
        }
        let Shara2e7Doc::Editing { session, flattened } = doc else {
            return Err(WebErrorCode::UnsafeExport);
        };
        if format == LocalFormat::Odp {
            return shara2e7_core::write::write_odp_bytes(session, None)
                .map_err(|e| map_shara2e7_err(&e));
        }
        let fallback = if *flattened {
            SceneFallbackReason::Flattened
        } else if self.format == LocalFormat::Odp {
            SceneFallbackReason::Simplified
        } else {
            SceneFallbackReason::None
        };
        match write_pptx_bytes(session) {
            Ok(bytes) => {
                tracing::info!(
                    name: "scene.export",
                    engine = WebEngine::Shara2e7.as_str(),
                    action = "export_pptx",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    fallback_reason = fallback.as_str(),
                    outcome = "ok",
                    "deck exported"
                );
                Ok(bytes)
            }
            Err(err) => {
                let code = map_shara2e7_err(&err);
                tracing::warn!(
                    name: "scene.export",
                    engine = WebEngine::Shara2e7.as_str(),
                    action = "export_pptx",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "failed",
                    code = code.as_str(),
                    "deck export failed"
                );
                Err(code)
            }
        }
    }

    fn close(&mut self) {
        self.doc = None;
        self.fills = Mutex::default();
        self.original_bytes.clear();
        self.source_digest = [0; 32];
        self.active_slide = 0;
        self.rev = 0;
        self.dirty = false;
        self.truncated = false;
        self.typing = None;
        self.text_open = None;
        self.smaller = None;
    }

    fn studio_ask(&mut self, ask: &StudioAsk, _bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        if *ask != StudioAsk::Designs {
            return Err(WebErrorCode::Unsupported);
        }
        match self.doc.as_ref().ok_or(WebErrorCode::Conflict)? {
            Shara2e7Doc::Editing { session, .. } => design::view(session).map(StudioView::Designs),
            // Masters are changed in the editor, which a reader starts first.
            Shara2e7Doc::Viewing { .. } => Err(WebErrorCode::Permission),
        }
    }

    fn scene_inspect(&self) -> Result<SceneReply, WebErrorCode> {
        Ok(SceneReply::Deck(self.summary()?))
    }

    fn scene_slide_detail(&self, slide: u64) -> Result<SlideDetail, WebErrorCode> {
        self.slide_detail(slide)
    }

    fn scene_edit_text(
        &mut self,
        target: Option<SceneTarget>,
    ) -> Result<Option<TextStyle>, WebErrorCode> {
        self.text_open = None;
        let Some(target) = target else {
            return Ok(None);
        };
        let (SceneTarget::Shape { slide, shape }, Some(Shara2e7Doc::Editing { session, .. })) =
            (target, self.doc.as_ref())
        else {
            return Err(WebErrorCode::Unsupported);
        };
        let el = session
            .slides()
            .iter()
            .find(|s| s.id == slide)
            .and_then(|s| s.element(shape))
            .ok_or(WebErrorCode::Conflict)?;
        let ElementKind::Shape { paragraphs, .. } = &el.kind else {
            return Err(WebErrorCode::Unsupported);
        };
        let run = paragraphs.iter().find_map(|p| p.runs.first());
        let shrunk = match el.text_frame.fit {
            Fit::Shrink { scale, .. } => (scale as f32 / 100_000.0).clamp(0.01, 1.0),
            Fit::Overflow | Fit::Grow => 1.0,
        };
        let points = run.map_or(NEW_TEXT_PT, |run| run.font_size) * shrunk;
        let (bounds, inset, angle) = text_box(el)?;
        let mut style = TextStyle::new(target, bounds, angle, points / 0.75)?;
        style.inset = inset;
        style.stand = match el.text_frame.anchor {
            Anchor::Top | Anchor::Spread => TextStand::Top,
            Anchor::Middle => TextStand::Middle,
            Anchor::Bottom => TextStand::Bottom,
        };
        if let Some(run) = run {
            style.color = run.color;
            style.bold = run.bold;
            style.italic = run.italic;
            style.underline = run.underline;
        }
        style.side = TextSide::Left;
        if let Some(p) = paragraphs.first() {
            style.rtl = p.rtl;
            style.side = look::side_of(p.align);
        }
        self.text_open = Some(target);
        Ok(Some(style))
    }

    fn exported(&mut self, format: LocalFormat) {
        if self.keeps_original(format) {
            // That file has everything.
            return;
        }
        if let Some(Shara2e7Doc::Editing { session, .. }) = self.doc.as_mut() {
            session.accept_losses();
        }
    }

    fn scene_losses(&self, rtl: bool) -> Result<String, WebErrorCode> {
        let Some(Shara2e7Doc::Editing { session, .. }) = self.doc.as_ref() else {
            // The file is saved as it was opened.
            return Ok(String::new());
        };
        if self.keeps_original(LocalFormat::Pptx) {
            return Ok(String::new());
        }
        let lost = loss::message(&session.losses(), session.slide_count(), rtl);
        Ok(clip_utf8(&lost, MAX_LOSSES_BYTES))
    }

    fn scene_hit_test(
        &self,
        page_or_slide: u64,
        point: ScenePoint,
    ) -> Result<Option<SceneTarget>, WebErrorCode> {
        let Some(Shara2e7Doc::Editing { session, .. }) = self.doc.as_ref() else {
            return Ok(None);
        };
        let Some(slide) = session.slides().iter().find(|s| s.id == page_or_slide) else {
            return Err(WebErrorCode::Conflict);
        };
        let hit = slide
            .elements
            .iter()
            .rev()
            .filter(|el| !el.kind.is_hidden())
            .find(|el| {
                let (lx, ly) = if el.rotation_deg.abs() > 0.01 {
                    rotate_point((point.x(), point.y()), el.bounds.center(), -el.rotation_deg)
                } else {
                    (point.x(), point.y())
                };
                let b = el.bounds;
                line_of(el).map_or_else(
                    || b.contains(lx, ly),
                    |rises| {
                        let (start, end) = if rises {
                            (b.y + b.h, b.y)
                        } else {
                            (b.y, b.y + b.h)
                        };
                        is_near_line((lx, ly), (b.x, start), (b.x + b.w, end), LINE_REACH)
                    },
                )
            })
            .map(|el| SceneTarget::Shape {
                slide: slide.id,
                shape: el.id,
            });
        Ok(hit)
    }

    fn scene_render_slide(
        &mut self,
        slide: u64,
        long_edge: u32,
        is_thumb: bool,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        if !is_thumb {
            self.active_slide = slide;
        }
        let pix = self.render_slide_pixmap(slide, long_edge, is_thumb, fonts)?;
        let w = pix.width();
        let h = pix.height();
        let _ = checked_len(w, h, limits.max_surface_px)?;
        Ok(Surface {
            w,
            h,
            stride: w * 4,
            premultiplied: true,
            partial: self.truncated,
            data: pix.take(),
        })
    }
}
