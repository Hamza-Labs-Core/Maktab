//! Rosoom diagram engine session for the dedicated `rosoom` WASM worker (`S01-06`).
//!
//! Opens editable `.drawio` diagrams via `DiagramSession::from_drawio`, creates blank
//! sessions via `DiagramSession::new_blank`, and opens standalone `.svg` files strictly
//! as inert read-only worker content through `SvgFonts::parse` (never raw DOM).
//!
//! Renders the active page with `rosoom_render::render_surface` and `LocalText`,
//! exposing `Preview.partial` visibly, preserving original bytes on no-op exports,
//! flagging `import_simplified` before `write_drawio`, and offering `write_svg` only as
//! an explicit single-page export.

use crate::dispatch::{Changed, EngineSession};
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use crate::rosoom_hold::{Hand, Moved};
use crate::rosoom_layers::{self, ActiveLayer};
use crate::rosoom_line::LineParts;
use crate::{rosoom_line, rosoom_look, rosoom_sharp};
use maktab_protocol::web::frame::{Command, Meta, Op, Point, Viewport, Window};
use maktab_protocol::web::line::{LineAct, LineAsk, LineHold, LineMove, LineView, NEAR_PARTS};
use maktab_protocol::web::look::LookChange;
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::scene::{
    text_sum, Arrow, DiagramEdgeSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary,
    DiagramSummary, KeyPress, Redraw, SceneAngle, SceneFallbackReason, SceneOp, ScenePoint,
    ScenePort, SceneRect, SceneReply, SceneTarget, SceneTrial, TextPlace, TextSide, TextStand,
    TextStyle, TypeJoin, MAX_DIAGRAM_PAGES, MAX_EDGE_POINTS, MAX_SCENE_NAME_BYTES,
    MAX_SUMMARY_EDGES, MAX_SUMMARY_NODES,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use rosoom_core::edit::{
    Cell, DiagramPage, DiagramSession, Held, Lettering, Look, NodeKind, Port, RouteKind, Terminal,
};
use rosoom_core::refusal::Refusal;
use rosoom_core::write::{write_drawio, write_svg};
use rosoom_core::{Align, Anchor, Box2, Document, Item, Page, SvgFonts, TextBox, Transform};
use rosoom_render::{changed_places, render_surface, render_tile, FontRegistry, LocalText};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_WIDTH: f32 = 1200.0;
const DEFAULT_HEIGHT: f32 = 800.0;
/// A label that is laid out only to see where the engine puts it.
const PROBE: &str = "x";
/// Areas of a sharp picture are drawn for so long during a drag. One that is begun is finished.
const MAX_DRAG_STEP_MS: u64 = 150;
/// The same after an edit, which nobody waits for with the next move.
const MAX_REDRAW_MS: u64 = 500;

enum RosoomDoc {
    Editable(Box<DiagramSession>),
    ReadOnly(Document),
}

/// The revision, the page, the text that is left out and the fonts.
type PageState = (u32, usize, Option<SceneTarget>, u32);

/// The page that a sharp picture shows. What changes next is found by comparing with it.
struct Picture {
    number: u32,
    page: Page,
    /// What it was made of. With a drag it is no page of the document.
    state: PageState,
    is_trial: bool,
}

/// Stateful Rosoom diagram session inside the dedicated `rosoom` worker.
pub struct RosoomSession {
    format: LocalFormat,
    original_bytes: Vec<u8>,
    source_digest: [u8; 32],
    doc: Option<RosoomDoc>,
    active_page: usize,
    /// Where new shapes go.
    active_layer: ActiveLayer,
    rev: u32,
    dirty: bool,
    last_partial: bool,
    /// Too large to edit: open for viewing only.
    too_large: bool,
    /// Parts of a too large diagram that could not be shown.
    left_out: bool,
    /// Why it cannot be edited, if the engine says so.
    refusal: Option<Refusal>,
    svg_fonts_epoch: u32,
    registered_epoch: u32,
    /// The label the last edit typed, while its undo step can still take more typing.
    typing: Option<Typing>,
    /// Labels the engine kept in another way than it was asked to.
    asked: HashMap<SceneTarget, Asked>,
    /// Labels that were without part of their formatting in the last saved file. The
    /// next save does not tell about them again, as on the desktop.
    saved_plain: HashSet<u64>,
    /// How the connector looks whose line was changed last. New ones look like it.
    look: Option<Look>,
    /// The selected connector as it is at this revision.
    line: Option<(u32, Arc<LineParts>)>,
    /// What the last edits moved of a connector.
    moved: Moved,
    /// The label the shell shows itself, because the caret is in it.
    text_open: Option<SceneTarget>,
    /// The sharp picture on screen.
    shown: Option<Picture>,
    /// The sharp picture that was drawn after it. The shell says with its next question
    /// whether it is on screen now.
    newer: Option<Picture>,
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

fn build_svg_fonts(fonts: &FontStore) -> Option<SvgFonts> {
    let files: Vec<Vec<u8>> = fonts.faces().map(|f| f.data().to_vec()).collect();
    if files.is_empty() {
        return None;
    }
    SvgFonts::from_bytes(files).ok()
}

fn to_node_kind(kind: DiagramNodeKind) -> NodeKind {
    match kind {
        DiagramNodeKind::Rectangle => NodeKind::Rectangle,
        DiagramNodeKind::RoundedRect => NodeKind::RoundedRect,
        DiagramNodeKind::Ellipse => NodeKind::Ellipse,
        DiagramNodeKind::Diamond => NodeKind::Diamond,
        DiagramNodeKind::Cylinder => NodeKind::Cylinder,
        DiagramNodeKind::Parallelogram => NodeKind::Parallelogram,
        DiagramNodeKind::TextBox => NodeKind::TextBox,
    }
}

pub(crate) fn from_node_kind(kind: NodeKind) -> DiagramNodeKind {
    match kind {
        NodeKind::Rectangle => DiagramNodeKind::Rectangle,
        NodeKind::RoundedRect => DiagramNodeKind::RoundedRect,
        NodeKind::Ellipse => DiagramNodeKind::Ellipse,
        NodeKind::Diamond => DiagramNodeKind::Diamond,
        NodeKind::Cylinder => DiagramNodeKind::Cylinder,
        NodeKind::Parallelogram => DiagramNodeKind::Parallelogram,
        NodeKind::TextBox => DiagramNodeKind::TextBox,
    }
}

pub(crate) fn to_port(port: ScenePort) -> Port {
    match port {
        ScenePort::North => Port::North,
        ScenePort::South => Port::South,
        ScenePort::East => Port::East,
        ScenePort::West => Port::West,
        ScenePort::Center => Port::Center,
        ScenePort::Floating | ScenePort::Near { .. } => Port::Floating,
    }
}

fn from_port(port: Port) -> ScenePort {
    match port {
        Port::North => ScenePort::North,
        Port::South => ScenePort::South,
        Port::East => ScenePort::East,
        Port::West => ScenePort::West,
        Port::Center | Port::Floating => ScenePort::Center,
        // The shell knows five ports: the nearest of them stands for any other place.
        Port::Fraction(x, y) => {
            let far = |port: &ScenePort| {
                let (px, py) = to_port(*port).drawio_ratio();
                (px - f32::from_bits(x)).powi(2) + (py - f32::from_bits(y)).powi(2)
            };
            ScenePort::ALL
                .into_iter()
                .min_by(|a, b| far(a).total_cmp(&far(b)))
                .unwrap_or(ScenePort::Center)
        }
    }
}

/// The place where a connector meets a node, exactly.
fn hash_port(buf: &mut Vec<u8>, end: Option<(u64, Port)>) {
    let Some((node, port)) = end else {
        buf.push(0);
        return;
    };
    buf.push(1);
    buf.extend_from_slice(&node.to_le_bytes());
    match port {
        Port::Floating => buf.push(6),
        Port::Fraction(x, y) => {
            buf.push(7);
            buf.extend_from_slice(&x.to_le_bytes());
            buf.extend_from_slice(&y.to_le_bytes());
        }
        port => buf.push(from_port(port).wire()),
    }
}

pub(crate) fn hash_text(buf: &mut Vec<u8>, text: &str) {
    buf.extend_from_slice(&(text.len() as u32).to_le_bytes());
    buf.extend_from_slice(text.as_bytes());
}

/// `page` with only one label, that of `target`, which is [`PROBE`]. The other shapes stay:
/// letters without a colour of their own get one that can be read on what is under them.
fn only_label(page: &DiagramPage, target: SceneTarget) -> DiagramPage {
    let mut only = page.clone();
    match target {
        SceneTarget::Node { node, .. } => {
            only.edges.clear();
            for n in &mut only.nodes {
                if n.id == node {
                    PROBE.clone_into(&mut n.label);
                } else {
                    leave_label_out(&mut n.label);
                }
                n.html_label = None;
            }
        }
        SceneTarget::Edge { edge, .. } => {
            only.edges.retain(|e| e.id == edge);
            for n in &mut only.nodes {
                leave_label_out(&mut n.label);
            }
            for e in &mut only.edges {
                PROBE.clone_into(&mut e.label);
                e.labels.clear();
            }
        }
        SceneTarget::Shape { .. } => {}
    }
    only
}

/// Draw a node without its label. A label with nothing in it can show the name of the
/// shape, so this one has a space.
fn leave_label_out(label: &mut String) {
    " ".clone_into(label);
}

/// Where [`PROBE`] is among `items`, and how it is turned and moved there.
fn find_probe(items: &[Item], at: Transform) -> Option<(&TextBox, Transform)> {
    items.iter().rev().find_map(|item| match item {
        Item::Text(text) if text.text == PROBE => Some((text, at)),
        Item::Group {
            transform, items, ..
        } => find_probe(items, at.pre_concat(*transform)),
        _ => None,
    })
}

/// How the engine lays out the text in `text`, turned and moved by `at`.
fn style_of(target: SceneTarget, text: &TextBox, at: Transform) -> Result<TextStyle, WebErrorCode> {
    let [left, top, right, bottom] = text.insets;
    let b = text.bounds;
    // A label with more room on one side is in the middle of a smaller box.
    let (mut w, mut h) = (b.w - (left - right).abs(), b.h - (top - bottom).abs());
    let (mut cx, mut cy) = b.center();
    if w > 1.0 && h > 1.0 {
        cx += (left - right) / 2.0;
        cy += (top - bottom) / 2.0;
    } else {
        (w, h) = (b.w, b.h);
    }
    let x = at.sx * cx + at.kx * cy + at.tx;
    let y = at.ky * cx + at.sy * cy + at.ty;
    let mut style = TextStyle::new(
        target,
        SceneRect::new(x - w / 2.0, y - h / 2.0, w, h)?,
        SceneAngle::new(at.ky.atan2(at.sx).to_degrees())?,
        text.size,
    )?;
    style.inset = ScenePoint::new(left.min(right).max(0.0), top.min(bottom).max(0.0))?;
    style.color = text.color;
    style.bold = text.bold;
    style.italic = text.italic;
    style.underline = text.underline;
    style.stand = match text.anchor {
        Anchor::Top => TextStand::Top,
        Anchor::Middle => TextStand::Middle,
        Anchor::Bottom => TextStand::Bottom,
    };
    style.side = match text.align {
        Align::Left => TextSide::Left,
        Align::Center => TextSide::Center,
        Align::Right => TextSide::Right,
    };
    Ok(style)
}

pub(crate) fn map_rosoom_err(err: &impl core::fmt::Display) -> WebErrorCode {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("limit")
        || msg.contains("exceed")
        || msg.contains("budget")
        || msg.contains("too large")
        || msg.contains("too deep")
        || msg.contains("too long")
        || msg.contains("too many")
    {
        WebErrorCode::Limit
    } else if msg.contains("not found") || msg.contains("out of bounds") || msg.contains("locked") {
        WebErrorCode::Conflict
    } else if msg.contains("cancelled") {
        WebErrorCode::Cancelled
    } else {
        WebErrorCode::Unsupported
    }
}

/// Why a file could not be opened.
fn open_code(err: &anyhow::Error) -> WebErrorCode {
    match Refusal::of(err) {
        Some(Refusal::Large) => WebErrorCode::Limit,
        Some(_) => WebErrorCode::Unsupported,
        None => map_rosoom_err(err),
    }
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

/// The label of `target` with its direction.
fn label_of(pages: &[DiagramPage], target: SceneTarget) -> Option<(&str, Option<bool>)> {
    match target {
        SceneTarget::Node { page, node } => {
            let node = pages
                .get(page as usize)?
                .nodes
                .iter()
                .find(|n| n.id == node)?;
            Some((node.label.as_str(), node.rtl))
        }
        SceneTarget::Edge { page, edge } => {
            let edge = pages
                .get(page as usize)?
                .edges
                .iter()
                .find(|e| e.id == edge)?;
            Some((edge.label.as_str(), edge.rtl))
        }
        SceneTarget::Shape { .. } => None,
    }
}

/// Is this a group without a label? A label would change how draw.io shows the group.
fn is_mute(pages: &[DiagramPage], target: SceneTarget) -> bool {
    let SceneTarget::Node { page, node } = target else {
        return false;
    };
    let page = pages.get(page as usize);
    page.is_some_and(|p| p.nodes.iter().any(|n| n.id == node && n.is_mute()))
}

fn set_label(
    session: &mut DiagramSession,
    target: SceneTarget,
    text: String,
    rtl: Option<bool>,
) -> Result<(), WebErrorCode> {
    match target {
        SceneTarget::Node { page, node } => session.set_node_label(page as usize, node, text, rtl),
        SceneTarget::Edge { page, edge } => session.set_edge_label(page as usize, edge, text, rtl),
        SceneTarget::Shape { .. } => return Err(WebErrorCode::Unsupported),
    }
    .map_err(|e| map_rosoom_err(&e))
}

/// Make an edit that comes from dragging. It gives the object it is about, and whether
/// anything changed: when not, there is nothing to undo either.
fn drag(
    session: &mut DiagramSession,
    op: &SceneOp,
    look: Option<&Look>,
) -> Result<(u64, bool), WebErrorCode> {
    let before = session.revision();
    match op {
        SceneOp::Move {
            target: SceneTarget::Node { page, node },
            delta,
        } => session
            .move_node(*page as usize, *node, delta.dx(), delta.dy())
            .map(|()| (*node, true)),
        SceneOp::Resize {
            target: SceneTarget::Node { page, node },
            bounds,
        } => {
            let bounds = Box2::new(bounds.x(), bounds.y(), bounds.w(), bounds.h());
            session
                .resize_node(*page as usize, *node, bounds)
                // The row of a table is always as wide as the table.
                .map(|()| (*node, session.revision() != before))
        }
        SceneOp::Rotate {
            target: SceneTarget::Node { page, node },
            angle,
        } => session
            .rotate_node(*page as usize, *node, angle.degrees())
            // A table, a group and an official logo stay upright.
            .map(|()| (*node, session.revision() != before)),
        // Its free ends and its bends. What is attached stays with its shape.
        SceneOp::Move {
            target: SceneTarget::Edge { page, edge },
            delta,
        } => session
            .move_edge(*page as usize, *edge, delta.dx(), delta.dy())
            .map(|changed| (*edge, changed)),
        SceneOp::Bend {
            target: SceneTarget::Edge { page, edge },
            part,
            to,
            near,
            level,
        } => session
            .bend(
                *page as usize,
                *edge,
                rosoom_line::to_grip(*part),
                (to.x(), to.y()),
                *near as f32 / NEAR_PARTS,
                *level,
            )
            .map(|changed| (*edge, changed)),
        SceneOp::SetEnd {
            target: SceneTarget::Edge { page, edge },
            start,
            to,
        } => session
            .set_terminal(*page as usize, *edge, *start, rosoom_line::to_terminal(*to))
            .map(|changed| (*edge, changed)),
        SceneOp::Connect {
            from,
            to,
            route,
            label,
        } => {
            if from.page != to.page {
                return Err(WebErrorCode::Conflict);
            }
            let Some(end) = rosoom_line::goal(session, from, to) else {
                return Ok((from.node, false));
            };
            let kind = rosoom_line::to_kind(*route);
            let ends = [rosoom_line::start(session, from), end];
            rosoom_line::connect(session, from.page as usize, ends, kind, label, look)
                .map(|edge| (edge, true))
        }
        _ => return Err(WebErrorCode::Unsupported),
    }
    .map_err(|e| map_rosoom_err(&e))
}

/// The look that new connectors take over from `change`: that of the first connector it is
/// for. What is about letters says nothing about lines.
fn line_look(
    session: &DiagramSession,
    targets: &[SceneTarget],
    change: &LookChange,
) -> Option<Look> {
    if !matches!(
        change,
        LookChange::Outline(_) | LookChange::LineWidth(_) | LookChange::Dashed(_)
    ) {
        return None;
    }
    targets.iter().find_map(|target| match *target {
        SceneTarget::Edge { page, edge } => {
            let page = session.pages().get(page as usize)?;
            page.edges.iter().find(|e| e.id == edge).map(|e| e.look())
        }
        _ => None,
    })
}

/// The diagram as it will be after `trial`, which is on `page`. It is a copy without anything
/// to undo or on other pages, so nothing that is tried can stay in the document.
fn tried(
    session: &DiagramSession,
    trial: &SceneTrial,
    page: usize,
    look: Option<&Look>,
) -> Result<DiagramSession, WebErrorCode> {
    let mut copy = session.trial_copy(page);
    // The very connector that is made when it reaches a shape, with a free end until then.
    let (from, to) = match trial {
        SceneTrial::Edit(op) => {
            let (_, changed) = drag(&mut copy, op, look)?;
            match op {
                SceneOp::Connect { from, to, .. } if !changed => match to.port {
                    ScenePort::Near { at, .. } => (from, at),
                    _ => return Ok(copy),
                },
                _ => return Ok(copy),
            }
        }
        SceneTrial::Line { from, to } => (from, *to),
    };
    let ends = [
        rosoom_line::start(&copy, from),
        Terminal::Point(to.x(), to.y()),
    ];
    let page = from.page as usize;
    rosoom_line::connect(&mut copy, page, ends, RouteKind::Curved, "", look)
        .map_err(|e| map_rosoom_err(&e))?;
    Ok(copy)
}

/// The pixels to a unit of the page.
fn scale_of(view: Viewport) -> Result<f32, WebErrorCode> {
    let scale = (f64::from(view.scale) / f64::from(Viewport::UNIT_SCALE)) as f32;
    if scale.is_finite() && scale > 0.0 && scale <= 64.0 {
        Ok(scale)
    } else {
        Err(WebErrorCode::BadFrame)
    }
}

fn looks_like_drawio(bytes: &[u8]) -> bool {
    let Ok(s) = core::str::from_utf8(bytes) else {
        return false;
    };
    let lower = s.trim_start_matches('\u{feff}').to_ascii_lowercase();
    lower.contains("<mxfile") || lower.contains("<mxgraphmodel")
}

/// The label the last edit typed.
#[derive(Clone, Copy)]
struct Typing {
    place: TextPlace,
    /// It has an undo step, which more typing goes into.
    step: bool,
}

/// A label the engine kept in another way than it was typed: the rows of a list are
/// numbered anew. An edit sent before that was known goes on from the typed text.
struct Asked {
    typed: String,
    kept: String,
}

impl Default for RosoomSession {
    fn default() -> Self {
        Self::new(no_clock)
    }
}

impl RosoomSession {
    /// Open a `.drawio` file for editing. One the engine cannot edit is opened for
    /// viewing instead, whole if it can be, else with the pages and shapes that fit.
    fn open_drawio(&mut self, bytes: &[u8]) -> anyhow::Result<RosoomDoc> {
        let err = match DiagramSession::from_drawio(bytes) {
            Ok(session) => return Ok(RosoomDoc::Editable(Box::new(session))),
            Err(err) => err,
        };
        let refusal = Refusal::of(&err);
        let too_large = open_code(&err) == WebErrorCode::Limit;
        if refusal.is_none() && !too_large {
            return Err(err);
        }
        let shown = match rosoom_core::parse(bytes) {
            Ok(doc) => (doc, false),
            Err(_) => match crate::rosoom_fit::show_what_fits(bytes) {
                Some(shown) => shown,
                None => return Err(err),
            },
        };
        self.too_large = too_large;
        self.refusal = refusal;
        self.left_out = shown.1;
        Ok(RosoomDoc::ReadOnly(shown.0))
    }

    pub fn new(clock: fn() -> u64) -> Self {
        Self {
            format: LocalFormat::Drawio,
            original_bytes: Vec::new(),
            source_digest: [0; 32],
            doc: None,
            active_page: 0,
            active_layer: ActiveLayer::default(),
            rev: 0,
            dirty: false,
            last_partial: false,
            too_large: false,
            left_out: false,
            refusal: None,
            svg_fonts_epoch: 0,
            registered_epoch: 0,
            typing: None,
            asked: HashMap::new(),
            saved_plain: HashSet::new(),
            look: None,
            line: None,
            shown: None,
            newer: None,
            moved: Moved::default(),
            text_open: None,
            clock,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"rosoom-v8");
        buf.extend_from_slice(self.format.as_str().as_bytes());
        buf.extend_from_slice(&self.source_digest);
        buf.extend_from_slice(&(self.active_page as u32).to_le_bytes());
        self.active_layer.hash(&mut buf);
        match &self.doc {
            Some(RosoomDoc::Editable(session)) => {
                buf.push(1);
                buf.push(u8::from(session.import_simplified()));
                buf.extend_from_slice(&(session.pages().len() as u32).to_le_bytes());
                for page in session.pages() {
                    buf.extend_from_slice(&(page.name.len() as u32).to_le_bytes());
                    buf.extend_from_slice(page.name.as_bytes());
                    buf.extend_from_slice(&page.width.to_bits().to_le_bytes());
                    buf.extend_from_slice(&page.height.to_bits().to_le_bytes());
                    buf.extend_from_slice(&(page.layers.len() as u32).to_le_bytes());
                    for layer in &page.layers {
                        hash_text(&mut buf, &layer.name);
                        buf.push(u8::from(layer.hidden) | (u8::from(layer.locked) << 1));
                    }
                    buf.extend_from_slice(&(page.nodes.len() as u32).to_le_bytes());
                    for node in &page.nodes {
                        buf.extend_from_slice(&node.id.to_le_bytes());
                        buf.push(from_node_kind(node.kind).wire());
                        buf.extend_from_slice(&node.bounds.x.to_bits().to_le_bytes());
                        buf.extend_from_slice(&node.bounds.y.to_bits().to_le_bytes());
                        buf.extend_from_slice(&node.bounds.w.to_bits().to_le_bytes());
                        buf.extend_from_slice(&node.bounds.h.to_bits().to_le_bytes());
                        buf.extend_from_slice(&node.rotation_deg.to_bits().to_le_bytes());
                        buf.extend_from_slice(&(node.label.len() as u32).to_le_bytes());
                        buf.extend_from_slice(node.label.as_bytes());
                        buf.push(match node.rtl {
                            None => 0,
                            Some(false) => 1,
                            Some(true) => 2,
                        });
                        rosoom_look::hash_node(&mut buf, node);
                        // A move can put a node in a lane, and typing keeps the
                        // formatting inside a label.
                        hash_text(&mut buf, node.html_label.as_deref().unwrap_or_default());
                        hash_text(&mut buf, &node.source_style);
                        buf.extend_from_slice(&node.group_id.unwrap_or(0).to_le_bytes());
                        buf.extend_from_slice(&(node.layer as u32).to_le_bytes());
                        buf.push(u8::from(node.locked));
                        buf.push(u8::from(node.state.hidden));
                    }
                    buf.extend_from_slice(&(page.edges.len() as u32).to_le_bytes());
                    for edge in &page.edges {
                        buf.extend_from_slice(&edge.id.to_le_bytes());
                        hash_port(&mut buf, edge.from_node);
                        hash_port(&mut buf, edge.to_node);
                        for free in [edge.from_point, edge.to_point] {
                            buf.push(u8::from(free.is_some()));
                            let (x, y) = free.unwrap_or_default();
                            buf.extend_from_slice(&x.to_bits().to_le_bytes());
                            buf.extend_from_slice(&y.to_bits().to_le_bytes());
                        }
                        // A line bent by hand no longer finds its way by itself.
                        buf.push(u8::from(edge.finds_its_way()));
                        buf.extend_from_slice(&(edge.waypoints.len() as u32).to_le_bytes());
                        for (x, y) in &edge.waypoints {
                            buf.extend_from_slice(&x.to_bits().to_le_bytes());
                            buf.extend_from_slice(&y.to_bits().to_le_bytes());
                        }
                        buf.extend_from_slice(&(edge.labels.len() as u32).to_le_bytes());
                        for label in &edge.labels {
                            buf.extend_from_slice(&label.id.to_le_bytes());
                            hash_text(&mut buf, &label.text);
                        }
                        buf.push(u8::from(edge.orthogonal) | u8::from(edge.curved) << 1);
                        buf.extend_from_slice(&(edge.label.len() as u32).to_le_bytes());
                        buf.extend_from_slice(edge.label.as_bytes());
                        buf.push(match edge.rtl {
                            None => 0,
                            Some(false) => 1,
                            Some(true) => 2,
                        });
                        rosoom_look::hash_edge(&mut buf, edge);
                        // Typing keeps the formatting inside these labels too. The engine
                        // gives it out only as a part of all it knows about the connector.
                        if !(edge.label.is_empty() && edge.labels.is_empty()) {
                            hash_text(&mut buf, &format!("{edge:?}"));
                        }
                    }
                }
            }
            Some(RosoomDoc::ReadOnly(doc)) => {
                buf.push(2);
                buf.extend_from_slice(&(doc.pages.len() as u32).to_le_bytes());
                for p in &doc.pages {
                    buf.extend_from_slice(&p.width.to_bits().to_le_bytes());
                    buf.extend_from_slice(&p.height.to_bits().to_le_bytes());
                    buf.extend_from_slice(&(p.items.len() as u32).to_le_bytes());
                }
            }
            None => buf.push(0),
        }
        sha256(&buf)
    }

    /// The parts of a connector as it is now. `None` when it is not there, or is locked.
    pub fn line_parts(&self, page: u32, edge: u64) -> Option<LineParts> {
        let Some(RosoomDoc::Editable(session)) = &self.doc else {
            return None;
        };
        rosoom_line::parts(session.pages().get(page as usize)?, page, edge)
    }

    /// The same, worked out once for each revision: a drag asks for it all the time.
    fn known_line(&mut self, page: u32, edge: u64) -> Option<Arc<LineParts>> {
        let known = self.line.as_ref();
        if let Some((_, line)) =
            known.filter(|(rev, line)| (*rev, line.page, line.edge) == (self.rev, page, edge))
        {
            return Some(line.clone());
        }
        let line = Arc::new(self.line_parts(page, edge)?);
        self.line = Some((self.rev, line.clone()));
        Some(line)
    }

    /// The edit that `op` is on the connector as it is now, and what it leaves held. `None`
    /// when it does nothing.
    fn line_edit(&mut self, op: &LineMove) -> Result<Option<(SceneOp, LineHold)>, WebErrorCode> {
        let line = self.known_line(op.page, op.edge);
        let Some(RosoomDoc::Editable(session)) = &self.doc else {
            return Err(WebErrorCode::Permission);
        };
        Ok(line.and_then(|line| {
            let hand = Hand::new(session, &line, op.pixel);
            let hold = self.moved.held_by(&line, op)?;
            hand.edit(hold.0, hand.find(hold)?, &op.act)
        }))
    }

    /// Do what an arrow key `moves`. The engine says whether it is a part of the step before.
    fn press(
        &mut self,
        id: [u8; 16],
        key: KeyPress,
        moves: &SceneOp,
        typing: Option<Typing>,
    ) -> Result<Patch, WebErrorCode> {
        let (page, cell) = match *moves {
            SceneOp::Move {
                target: SceneTarget::Node { page, node },
                ..
            } => (page, Cell::Shape(node)),
            SceneOp::Move {
                target: SceneTarget::Edge { page, edge },
                ..
            } => (page, Cell::Line(edge)),
            SceneOp::Line(line) => (line.page, Cell::Line(line.edge)),
            _ => return Err(WebErrorCode::Unsupported),
        };
        let Some(RosoomDoc::Editable(session)) = &mut self.doc else {
            return Err(WebErrorCode::Permission);
        };
        let held = Held {
            way: match key.arrow {
                Arrow::Left => (-1, 0),
                Arrow::Right => (1, 0),
                Arrow::Up => (0, -1),
                Arrow::Down => (0, 1),
            },
            page: page as usize,
            cells: vec![cell],
        };
        session.press(held, key.repeats, Duration::from_millis(key.at));
        let op = Op {
            id,
            command: Command::SceneOp(moves.clone()),
        };
        let done = self.edit(&op, typing);
        if let Some(RosoomDoc::Editable(session)) = &mut self.doc {
            session.pressed();
        }
        done
    }

    /// Apply `op`. `typing` is what the edit before it typed.
    fn edit(&mut self, op: &Op, typing: Option<Typing>) -> Result<Patch, WebErrorCode> {
        let started = (self.clock)();
        // What the page says about a connector is one of the edits below.
        let held = match &op.command {
            Command::SceneOp(SceneOp::Line(line)) => {
                Some((line, self.line_edit(line)?.ok_or(WebErrorCode::Unchanged)?))
            }
            _ => None,
        };
        let Some(RosoomDoc::Editable(session)) = self.doc.as_mut() else {
            return Err(WebErrorCode::Permission);
        };

        let (action_name, focus) = match &op.command {
            Command::Scene(legacy) => {
                let target_id = if session
                    .pages()
                    .get(self.active_page)
                    .is_some_and(|p| p.nodes.iter().any(|n| n.id == legacy.node))
                {
                    legacy.node
                } else {
                    // Legacy test-adapter compatibility for blank docs: ensure node exists.
                    session
                        .add_node(
                            self.active_page,
                            NodeKind::Rectangle,
                            Box2::new(40.0, 40.0, 120.0, 60.0),
                            "",
                        )
                        .map_err(|e| map_rosoom_err(&e))?
                };
                session
                    .move_node(
                        self.active_page,
                        target_id,
                        legacy.dx as f32,
                        legacy.dy as f32,
                    )
                    .map_err(|e| map_rosoom_err(&e))?;
                ("move", Some(target_id))
            }
            Command::SceneOp(scene_op) => {
                let scene_op = held.as_ref().map_or(scene_op, |(_, (op, _))| op);
                let name = scene_op.action_name();
                let focus_id = match scene_op {
                    SceneOp::AddNode {
                        page,
                        kind,
                        bounds,
                        label,
                        rtl,
                    } => {
                        let p = *page as usize;
                        let layer = self.active_layer.on(session, p);
                        let id = session
                            .insert_node(
                                p,
                                layer,
                                to_node_kind(*kind),
                                Box2::new(bounds.x(), bounds.y(), bounds.w(), bounds.h()),
                                label.clone(),
                            )
                            .map_err(|e| map_rosoom_err(&e))?;
                        if rtl.is_some() {
                            // A direction that differs from the detected one needs a second
                            // call, so it is made only then. If it fails the new node is
                            // taken back: a refused edit leaves the document as it was.
                            let auto_rtl = rosoom_core::edit::label_rtl(None, label);
                            if *rtl != Some(auto_rtl) {
                                if let Err(e) = session.set_node_label(p, id, label.clone(), *rtl) {
                                    session.undo();
                                    return Err(map_rosoom_err(&e));
                                }
                            }
                        }
                        self.active_page = p;
                        Some(id)
                    }
                    SceneOp::Move { .. }
                    | SceneOp::Resize { .. }
                    | SceneOp::Rotate { .. }
                    | SceneOp::Connect { .. }
                    | SceneOp::Bend { .. }
                    | SceneOp::SetEnd { .. } => {
                        let (id, changed) = drag(session, scene_op, self.look.as_ref())?;
                        if !changed {
                            return Err(WebErrorCode::Unchanged);
                        }
                        Some(id)
                    }
                    SceneOp::RemoveBend {
                        target: SceneTarget::Edge { page, edge },
                        part,
                    } => {
                        let changed = session
                            .remove_bend(*page as usize, *edge, rosoom_line::to_grip(*part))
                            .map_err(|e| map_rosoom_err(&e))?;
                        if !changed {
                            return Err(WebErrorCode::Unchanged);
                        }
                        Some(*edge)
                    }
                    SceneOp::Label { target, .. } if is_mute(session.pages(), *target) => {
                        return Err(WebErrorCode::Unsupported);
                    }
                    SceneOp::Label { target, text, rtl } => match *target {
                        SceneTarget::Node { page, node } => {
                            session
                                .set_node_label(page as usize, node, text.clone(), *rtl)
                                .map_err(|e| map_rosoom_err(&e))?;
                            Some(node)
                        }
                        SceneTarget::Edge { page, edge } => {
                            session
                                .set_edge_label(page as usize, edge, text.clone(), *rtl)
                                .map_err(|e| map_rosoom_err(&e))?;
                            Some(edge)
                        }
                        _ => return Err(WebErrorCode::Unsupported),
                    },
                    SceneOp::Type(edit) => {
                        let TextPlace::On(target) = edit.place else {
                            return Err(WebErrorCode::Unsupported);
                        };
                        if is_mute(session.pages(), target) {
                            return Err(WebErrorCode::Unsupported);
                        }
                        let (now, rtl) =
                            label_of(session.pages(), target).ok_or(WebErrorCode::Conflict)?;
                        let ahead = (self.asked.get(&target))
                            .filter(|asked| asked.kept == now && text_sum(now) != edit.base);
                        let next = edit.apply(ahead.map_or(now, |asked| asked.typed.as_str()))?;
                        let rtl = edit.rtl.or(rtl);
                        // Typing goes on in the undo step it started: that step is taken
                        // back first, so one Undo later brings the old label back whole.
                        let joins = edit.join != TypeJoin::New
                            && typing.is_some_and(|now| now.step && now.place == edit.place);
                        let undone = joins && session.undo();
                        let step = label_of(session.pages(), target) != Some((next.as_str(), rtl));
                        if step {
                            if let Err(code) = set_label(session, target, next.clone(), rtl) {
                                if undone {
                                    session.redo();
                                }
                                return Err(code);
                            }
                        }
                        self.typing = Some(Typing {
                            place: edit.place,
                            step,
                        });
                        match label_of(session.pages(), target) {
                            Some((kept, _)) if kept != next => {
                                let kept = kept.to_owned();
                                self.asked.insert(target, Asked { kept, typed: next });
                            }
                            _ => {
                                self.asked.remove(&target);
                            }
                        }
                        Some(target.semantic_id())
                    }
                    SceneOp::Format { target, change } => {
                        rosoom_look::format(session, &[*target], change)?;
                        self.look = line_look(session, &[*target], change).or(self.look.take());
                        Some(target.semantic_id())
                    }
                    SceneOp::FormatAll { targets, change } => {
                        rosoom_look::format(session, targets, change)?;
                        self.look = line_look(session, targets, change).or(self.look.take());
                        targets.first().map(|target| target.semantic_id())
                    }
                    SceneOp::DeleteTarget { target } => match *target {
                        SceneTarget::Node { page, node } => {
                            session
                                .delete_node(page as usize, node)
                                .map_err(|e| map_rosoom_err(&e))?;
                            None
                        }
                        SceneTarget::Edge { page, edge } => {
                            session
                                .delete_edge(page as usize, edge)
                                .map_err(|e| map_rosoom_err(&e))?;
                            None
                        }
                        _ => return Err(WebErrorCode::Unsupported),
                    },
                    SceneOp::BringToFront {
                        target: SceneTarget::Node { page, node },
                    } => {
                        session
                            .bring_to_front(*page as usize, *node)
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(*node)
                    }
                    SceneOp::SendToBack {
                        target: SceneTarget::Node { page, node },
                    } => {
                        session
                            .send_to_back(*page as usize, *node)
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(*node)
                    }
                    SceneOp::Undo => {
                        if !session.undo() {
                            return Err(WebErrorCode::Conflict);
                        }
                        None
                    }
                    SceneOp::Redo => {
                        if !session.redo() {
                            return Err(WebErrorCode::Conflict);
                        }
                        None
                    }
                    _ => return Err(WebErrorCode::Unsupported),
                };
                (name, focus_id)
            }
            Command::Studio(edit) => (
                edit.scene_action(),
                rosoom_layers::apply(session, edit, &mut self.active_layer)?,
            ),
            _ => return Err(WebErrorCode::Unsupported),
        };

        self.rev = self.rev.saturating_add(match &op.command {
            Command::SceneOp(op) => op.steps(),
            _ => 1,
        });
        match held {
            Some((line, (_, now))) => {
                let is_there = line.act != LineAct::Remove;
                self.moved.add(self.rev, line, is_there.then_some(now));
            }
            None => self.moved.forget(),
        }
        self.dirty = match &self.doc {
            Some(RosoomDoc::Editable(s)) => s.is_dirty(),
            _ => false,
        };
        tracing::info!(
            name: "scene.commit",
            engine = WebEngine::Rosoom.as_str(),
            action = action_name,
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            outcome = "ok",
            "diagram mutation committed"
        );
        let mut patch = self.build_semantic_patch(Window {
            start: 0,
            len: MAX_PATCH_NODES as u32,
        })?;
        patch.focus = focus;
        Ok(patch)
    }

    fn meta(&self) -> Result<Meta, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        let (blocks, editable, rtl) = match doc {
            RosoomDoc::Editable(session) => {
                let count = session
                    .pages()
                    .first()
                    .map_or(0, |p| p.nodes.len() + p.edges.len())
                    .min(u32::MAX as usize) as u32;
                let rtl = session.pages().first().is_some_and(|p| {
                    p.nodes
                        .iter()
                        .any(|n| n.rtl.unwrap_or_else(|| text_is_rtl(&n.label)))
                });
                (count, true, rtl)
            }
            RosoomDoc::ReadOnly(parsed) => {
                let count = parsed.pages.len().min(u32::MAX as usize) as u32;
                (count, false, false)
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

    fn summary(&self) -> Result<DiagramSummary, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        match doc {
            RosoomDoc::Editable(session) => {
                let mut pages = Vec::new();
                for (p_idx, page) in session.pages().iter().take(MAX_DIAGRAM_PAGES).enumerate() {
                    pages.push(build_editable_page_summary(session, p_idx, page)?);
                }
                Ok(DiagramSummary {
                    rev: self.rev,
                    format: self.format,
                    editable: true,
                    import_simplified: session.import_simplified(),
                    // Items past the list caps are drawn but not listed: say so.
                    partial: self.last_partial
                        || session.pages().len() > MAX_DIAGRAM_PAGES
                        || session.pages().iter().any(|page| {
                            page.nodes.len() > MAX_SUMMARY_NODES
                                || page.edges.len() > MAX_SUMMARY_EDGES
                        }),
                    view_only: Default::default(),
                    can_undo: session.can_undo(),
                    can_redo: session.can_redo(),
                    dirty: self.dirty,
                    too_large: false,
                    pages,
                })
            }
            RosoomDoc::ReadOnly(parsed) => {
                let mut pages = Vec::new();
                for (p_idx, page) in parsed.pages.iter().take(MAX_DIAGRAM_PAGES).enumerate() {
                    pages.push(DiagramPageSummary {
                        index: p_idx as u32,
                        name: clip_utf8(&page.name, MAX_SCENE_NAME_BYTES),
                        width_bits: page.width.max(1.0).to_bits(),
                        height_bits: page.height.max(1.0).to_bits(),
                        hides_a_label: false,
                        nodes: Vec::new(),
                        edges: Vec::new(),
                    });
                }
                Ok(DiagramSummary {
                    rev: self.rev,
                    format: self.format,
                    editable: false,
                    import_simplified: false,
                    partial: self.last_partial
                        || self.left_out
                        || parsed.pages.len() > MAX_DIAGRAM_PAGES
                        || !parsed.external.is_empty()
                        || !parsed.unshown.is_empty(),
                    view_only: [false, true].map(|arabic| {
                        let why = self.refusal.map(|why| why.reason(arabic));
                        why.unwrap_or_default().to_owned()
                    }),
                    can_undo: false,
                    can_redo: false,
                    dirty: false,
                    too_large: self.too_large,
                    pages,
                })
            }
        }
    }

    /// Do something with the document as it would be after `trial`, or with the one there is. An
    /// error leaves it as it was, too.
    fn as_tried<T>(
        &mut self,
        trial: Option<&SceneTrial>,
        page: u32,
        act: impl FnOnce(&mut Self, bool) -> Result<T, WebErrorCode>,
    ) -> Result<T, WebErrorCode> {
        let line = match trial {
            Some(SceneTrial::Edit(SceneOp::Line(op))) => self.line_edit(op)?,
            _ => None,
        };
        let line = line.map(|(op, _)| SceneTrial::Edit(op));
        let trial = match trial {
            // It changes nothing, and is drawn as it is.
            Some(SceneTrial::Edit(SceneOp::Line(_))) => line.as_ref(),
            trial => trial,
        };
        let Some(trial) = trial else {
            return act(self, false);
        };
        let Some(RosoomDoc::Editable(session)) = &self.doc else {
            return Err(WebErrorCode::Permission);
        };
        let copy = RosoomDoc::Editable(Box::new(tried(
            session,
            trial,
            page as usize,
            self.look.as_ref(),
        )?));
        let partial = self.last_partial;
        let document = self.doc.replace(copy);
        let done = act(self, true);
        self.doc = document;
        self.last_partial = partial;
        done
    }

    /// What `page` has in the picture `ask.view` that the one on screen has not. `None` when
    /// that is about all, or takes too long.
    fn redrawn(
        &self,
        page: &Page,
        ask: &Redraw,
        limits: &Limits,
    ) -> Result<Option<Changed>, WebErrorCode> {
        let scale = scale_of(ask.view)?;
        let most = limits.max_surface_px;
        let places = self.shown.as_ref();
        let places = places.and_then(|shown| changed_places(&shown.page, page));
        let areas = places.and_then(|at| rosoom_sharp::areas(&at, ask.view, scale, most));
        let Some(areas) = areas else {
            return Ok(None);
        };
        if areas.is_empty() {
            return Ok(Some((Vec::new(), None)));
        }
        let Some((areas, size)) = rosoom_sharp::side_by_side(areas, most) else {
            return Ok(None);
        };
        // A hand that drags sees the usual picture sooner then.
        let time = if ask.trial.is_some() {
            MAX_DRAG_STEP_MS
        } else {
            MAX_REDRAW_MS
        };
        let started = (self.clock)();
        let go_on = || {
            (self.clock)().saturating_sub(started) <= time && !self.cancel.load(Ordering::Relaxed)
        };
        let drawn = rosoom_sharp::draw(page, ask.view, scale, &areas, size, most, go_on);
        Ok(drawn.map(|data| {
            let surface = Surface {
                w: size.0,
                h: size.1,
                stride: size.0 * 4,
                premultiplied: true,
                partial: false,
                data,
            };
            (areas, Some(surface))
        }))
    }

    fn forget_pictures(&mut self) {
        self.shown = None;
        self.newer = None;
    }

    /// What the page is made of now.
    fn page_state(&mut self, page_idx: usize, fonts: &FontStore) -> PageState {
        register_fonts(fonts, &mut self.registered_epoch);

        // If standalone SVG was opened before Base fonts finished installing, reparse with SvgFonts.
        if self.format == LocalFormat::Svg
            && matches!(self.doc.as_ref(), Some(RosoomDoc::ReadOnly(_)))
            && self.svg_fonts_epoch != fonts.epoch()
        {
            if let Some(svg_fonts) = build_svg_fonts(fonts) {
                if let Ok(parsed) = svg_fonts.parse(&self.original_bytes) {
                    self.doc = Some(RosoomDoc::ReadOnly(parsed));
                    self.svg_fonts_epoch = fonts.epoch();
                }
            }
        }
        (self.rev, page_idx, self.text_open, fonts.epoch())
    }

    /// The page as it is drawn.
    fn lowered_page(&self, page_idx: usize) -> Result<Page, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        let mut lowered_page = match doc {
            RosoomDoc::Editable(session) => {
                let shown = if page_idx < session.pages().len() {
                    page_idx
                } else {
                    0
                };
                // Labels show the values of their `%name%` placeholders.
                let mut page = session.shown_page(shown);
                // The shell shows the label the caret is in.
                match self.text_open {
                    Some(SceneTarget::Node { page: at, node }) if at as usize == page_idx => {
                        for n in &mut page.to_mut().nodes {
                            if n.id == node {
                                leave_label_out(&mut n.label);
                                n.html_label = None;
                            }
                        }
                    }
                    Some(SceneTarget::Edge { page: at, edge }) if at as usize == page_idx => {
                        for e in &mut page.to_mut().edges {
                            if e.id == edge {
                                e.label.clear();
                            }
                        }
                    }
                    _ => {}
                }
                page.lower().map_err(|e| map_rosoom_err(&e))?
            }
            RosoomDoc::ReadOnly(doc) => doc
                .pages
                .get(page_idx)
                .or_else(|| doc.pages.first())
                .ok_or(WebErrorCode::Conflict)?
                .clone(),
        };

        // The renderer normally fills the entire viewport white. Keep that default
        // only inside the page, unless the diagram has a background of its own.
        // This temporary display list is never used for saving or SVG export.
        lowered_page.background.get_or_insert([255; 4]);
        Ok(lowered_page)
    }

    fn render_page_internal(
        &mut self,
        page_idx: usize,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let _ = checked_len(view.w, view.h, limits.max_surface_px)?;
        // It takes the place of a sharp picture.
        self.forget_pictures();
        self.page_state(page_idx, fonts);
        let page = self.lowered_page(page_idx)?;
        self.render_lowered(&page, view, false)
    }

    fn render_lowered(
        &mut self,
        page: &Page,
        view: Viewport,
        // Others are shown beside it.
        is_tile: bool,
    ) -> Result<Surface, WebErrorCode> {
        let scale = scale_of(view)?;
        let tr = Transform::from_row(scale, 0.0, 0.0, scale, -(view.x as f32), -(view.y as f32));
        if !tr.is_valid() {
            return Err(WebErrorCode::BadFrame);
        }

        let cancel = Arc::clone(&self.cancel);
        let render = if is_tile { render_tile } else { render_surface };
        let preview = render(
            page,
            view.w,
            view.h,
            tr,
            &LocalText,
            &move || cancel.load(Ordering::Relaxed),
            true,
        )
        .map_err(|e| map_rosoom_err(&e))?;

        self.last_partial = preview.partial;
        if preview.partial {
            tracing::warn!(
                name: "scene.partial",
                engine = WebEngine::Rosoom.as_str(),
                fallback_reason = SceneFallbackReason::PartialRender.as_str(),
                outcome = "ok",
                "diagram viewport partially rendered"
            );
        }

        Ok(Surface {
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            premultiplied: true,
            partial: preview.partial,
            data: preview.pixmap.take(),
        })
    }

    fn build_semantic_patch(&self, window: Window) -> Result<Patch, WebErrorCode> {
        let doc = self.doc.as_ref().ok_or(WebErrorCode::Conflict)?;
        let fp = self.fingerprint();
        let start = window.start as usize;
        let len = (window.len as usize).min(MAX_PATCH_NODES);
        let mut nodes = Vec::new();
        match doc {
            RosoomDoc::Editable(session) => {
                if let Some(page) = session
                    .pages()
                    .get(self.active_page)
                    .or_else(|| session.pages().first())
                {
                    for node in &page.nodes {
                        nodes.push(Node {
                            id: node.id,
                            role: Role::Shape,
                            rtl: node.rtl.unwrap_or_else(|| text_is_rtl(&node.label)),
                            text: clip_utf8(&node.label, MAX_NODE_TEXT_BYTES),
                        });
                    }
                    for edge in &page.edges {
                        nodes.push(Node {
                            id: edge.id,
                            role: Role::Shape,
                            rtl: edge.rtl.unwrap_or_else(|| text_is_rtl(&edge.label)),
                            text: clip_utf8(&edge.label, MAX_NODE_TEXT_BYTES),
                        });
                    }
                }
            }
            RosoomDoc::ReadOnly(parsed) => {
                for (idx, page) in parsed.pages.iter().enumerate() {
                    nodes.push(Node {
                        id: idx as u64 + 1,
                        role: Role::Page,
                        rtl: text_is_rtl(&page.name),
                        text: clip_utf8(&page.name, MAX_NODE_TEXT_BYTES),
                    });
                }
            }
        }
        let total = nodes.len();
        let upserts: Vec<Node> = nodes.into_iter().skip(start).take(len).collect();
        let status = if start.saturating_add(len) < total || self.last_partial {
            PatchStatus::Partial
        } else if matches!(doc, RosoomDoc::ReadOnly(_)) {
            PatchStatus::ReadOnly
        } else {
            PatchStatus::Complete
        };
        Ok(Patch {
            rev: self.rev,
            view: 0,
            fingerprint: fp,
            upserts,
            removed: Vec::new(),
            focus: None,
            status,
        })
    }
}

fn build_editable_page_summary(
    session: &DiagramSession,
    p_idx: usize,
    page: &DiagramPage,
) -> Result<DiagramPageSummary, WebErrorCode> {
    // The engine changes only what is seen, is not locked, and is on an open layer.
    let mut open: Vec<u64> = page.nodes.iter().map(|n| n.id).collect();
    page.retain_open(&mut open);
    let open: HashSet<u64> = open.into_iter().collect();
    let dark_paper = rosoom_look::dark_paper(page);
    let inks = if page.nodes.iter().any(|n| n.plain_ink()) {
        page.plain_inks()
    } else {
        HashMap::new()
    };
    let mut nodes = Vec::with_capacity(page.nodes.len().min(MAX_SUMMARY_NODES));
    for node in page.nodes.iter().take(MAX_SUMMARY_NODES) {
        nodes.push(DiagramNodeSummary {
            id: node.id,
            kind: from_node_kind(node.kind),
            mute: node.is_mute(),
            bounds: SceneRect::new(node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h)?,
            angle: SceneAngle::new(node.rotation_deg)?,
            label: node.label.clone(),
            rtl: node.rtl,
            locked: !open.contains(&node.id),
            look: rosoom_look::of_node(
                page,
                node,
                open.contains(&node.id),
                inks.get(&Lettering::Shape(node.id)).copied(),
                dark_paper,
            ),
        });
    }
    let open: HashSet<u64> = page.open_lines().into_iter().collect();
    let mut edges = Vec::with_capacity(page.edges.len().min(MAX_SUMMARY_EDGES));
    for edge in page.edges.iter().take(MAX_SUMMARY_EDGES) {
        let resolved = session
            .resolve_edge_points(p_idx, edge.id)
            .unwrap_or_default();
        let mut points = Vec::with_capacity(resolved.len().min(MAX_EDGE_POINTS));
        for (x, y) in resolved.into_iter().take(MAX_EDGE_POINTS) {
            if let Ok(pt) = ScenePoint::new(x, y) {
                points.push(pt);
            }
        }
        edges.push(DiagramEdgeSummary {
            id: edge.id,
            from: edge.from_node.map(|(nid, p)| (nid, from_port(p))),
            to: edge.to_node.map(|(nid, p)| (nid, from_port(p))),
            points,
            label: edge.label.clone(),
            rtl: edge.rtl,
            orthogonal: edge.orthogonal,
            look: rosoom_look::of_edge(page, edge, open.contains(&edge.id)),
        });
    }
    // Rosoom now models a group with no explicit size as a node fitted to
    // its children. A shape filling that same box can cover the group label.
    let labels: HashMap<_, _> = page
        .nodes
        .iter()
        .filter(|node| node.group && !node.label.is_empty())
        .map(|node| (node.id, node.bounds))
        .collect();
    let hides_a_label = !labels.is_empty()
        && page.nodes.iter().any(|node| {
            !node.group && node.group_id.and_then(|id| labels.get(&id)) == Some(&node.bounds)
        });
    Ok(DiagramPageSummary {
        index: p_idx as u32,
        name: clip_utf8(&page.name, MAX_SCENE_NAME_BYTES),
        width_bits: page.width.max(1.0).to_bits(),
        height_bits: page.height.max(1.0).to_bits(),
        hides_a_label,
        nodes,
        edges,
    })
}

impl EngineSession for RosoomSession {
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
        if format.engine() != WebEngine::Rosoom {
            return Err(WebErrorCode::Unsupported);
        }
        if bytes.len() > WebEngine::Rosoom.max_file_bytes() as usize {
            return Err(WebErrorCode::Limit);
        }

        self.format = format;
        self.original_bytes = bytes.to_vec();
        self.source_digest = sha256(bytes);
        self.active_page = 0;
        self.active_layer = ActiveLayer::default();
        self.rev = 0;
        self.forget_pictures();
        self.line = None;
        self.moved.forget();
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
        self.refusal = None;
        self.svg_fonts_epoch = 0;

        let opened = match format {
            LocalFormat::Drawio => self.open_drawio(bytes),
            LocalFormat::Vsdx => rosoom_core::parse(bytes).map(|parsed| {
                // The native converter asks for raster ink only for shapes it cannot
                // represent. Keep those diagrams view-only instead of losing a shape.
                let session = DiagramSession::convert_visio(parsed.pages.iter(), true, |_, _| {
                    anyhow::bail!("Visio shape requires a raster fallback")
                });
                match session {
                    Ok(s) if parsed.unshown.is_empty() && parsed.external.is_empty() => {
                        RosoomDoc::Editable(Box::new(s))
                    }
                    _ => RosoomDoc::ReadOnly(parsed),
                }
            }),
            LocalFormat::MaktabDiagram => {
                if bytes.is_empty() {
                    DiagramSession::new_blank(DEFAULT_WIDTH, DEFAULT_HEIGHT)
                        .map(|session| RosoomDoc::Editable(Box::new(session)))
                } else if looks_like_drawio(bytes) {
                    self.open_drawio(bytes)
                } else {
                    rosoom_core::parse(bytes).map(RosoomDoc::ReadOnly)
                }
            }
            LocalFormat::Odg | LocalFormat::Fodg => {
                DiagramSession::from_odg(bytes).map(|(session, omitted)| {
                    self.left_out = !omitted.is_empty();
                    RosoomDoc::Editable(Box::new(session))
                })
            }
            LocalFormat::Svg => {
                if let Some(session) = drawing::editable_svg(bytes, false) {
                    Ok(RosoomDoc::Editable(Box::new(session)))
                } else {
                    rosoom_core::parse(bytes).map(RosoomDoc::ReadOnly)
                }
            }
            _ => return Err(WebErrorCode::Unsupported),
        };

        match opened {
            Ok(doc) => {
                let fallback = match &doc {
                    RosoomDoc::Editable(s) if s.import_simplified() => {
                        SceneFallbackReason::Simplified
                    }
                    RosoomDoc::ReadOnly(parsed)
                        if self.left_out
                            || !parsed.external.is_empty()
                            || !parsed.unshown.is_empty() =>
                    {
                        SceneFallbackReason::PartialRender
                    }
                    _ => SceneFallbackReason::None,
                };
                self.doc = Some(doc);
                tracing::info!(
                    name: "scene.open",
                    engine = WebEngine::Rosoom.as_str(),
                    action = "open",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    fallback_reason = fallback.as_str(),
                    outcome = "ok",
                    "diagram opened"
                );
                self.meta()
            }
            Err(err) => {
                let code = open_code(&err);
                self.doc = None;
                tracing::warn!(
                    name: "scene.open",
                    engine = WebEngine::Rosoom.as_str(),
                    action = "open",
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "failed",
                    code = code.as_str(),
                    "diagram open failed"
                );
                Err(code)
            }
        }
    }

    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        if !matches!(
            format,
            LocalFormat::Drawio
                | LocalFormat::Svg
                | LocalFormat::MaktabDiagram
                | LocalFormat::Vsdx
                | LocalFormat::Odg
                | LocalFormat::Fodg
        ) {
            return Err(WebErrorCode::Unsupported);
        }
        let mut meta = self.create(rtl)?;
        self.format = format;
        meta.format = format;
        Ok(meta)
    }

    fn create(&mut self, _rtl: bool) -> Result<Meta, WebErrorCode> {
        let started = (self.clock)();
        self.cancel.store(false, Ordering::SeqCst);
        let session = DiagramSession::new_blank(DEFAULT_WIDTH, DEFAULT_HEIGHT)
            .map_err(|e| map_rosoom_err(&e))?;
        self.format = LocalFormat::Drawio;
        self.original_bytes.clear();
        self.source_digest = [0; 32];
        self.doc = Some(RosoomDoc::Editable(Box::new(session)));
        self.active_page = 0;
        self.active_layer = ActiveLayer::default();
        self.rev = 0;
        self.forget_pictures();
        self.line = None;
        self.moved.forget();
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
        self.refusal = None;
        self.svg_fonts_epoch = 0;
        tracing::info!(
            name: "scene.open",
            engine = WebEngine::Rosoom.as_str(),
            action = "new",
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            fallback_reason = SceneFallbackReason::None.as_str(),
            outcome = "ok",
            "blank diagram created"
        );
        self.meta()
    }

    fn apply(&mut self, op: &Op, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        let typing = self.typing.take();
        let done = match &op.command {
            Command::SceneOp(SceneOp::Press { key, moves }) => {
                self.press(op.id, *key, moves, typing)
            }
            _ => {
                if let Some(RosoomDoc::Editable(session)) = &mut self.doc {
                    session.let_go();
                }
                self.edit(op, typing)
            }
        };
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
        let page = self.active_page;
        self.render_page_internal(page, view, limits, fonts)
    }

    fn describe(&self, window: Window, _fonts: &FontStore) -> Result<Patch, WebErrorCode> {
        self.build_semantic_patch(window)
    }

    fn hit(&self, point: Point, _fonts: &FontStore) -> Result<Selection, WebErrorCode> {
        let target = self.scene_hit_test(
            self.active_page as u64,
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
        // Preserve original bytes byte-for-byte on no-op exports.
        if !self.dirty && format == self.format && !self.original_bytes.is_empty() {
            tracing::info!(
                name: "scene.export",
                engine = WebEngine::Rosoom.as_str(),
                action = if format == LocalFormat::Vsdx {
                    "export_vsdx"
                } else if format == LocalFormat::Svg {
                    "export_svg"
                } else {
                    "export_drawio"
                },
                duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                fallback_reason = SceneFallbackReason::None.as_str(),
                outcome = "ok",
                "unchanged original diagram exported"
            );
            return Ok(self.original_bytes.clone());
        }

        let RosoomDoc::Editable(session) = doc else {
            return Err(WebErrorCode::UnsafeExport);
        };

        if matches!(format, LocalFormat::Odg | LocalFormat::Fodg) {
            if self.left_out || session.import_simplified() {
                return Err(WebErrorCode::UnsafeExport);
            }
            return drawing::odg(session, format == LocalFormat::Fodg)
                .ok_or(WebErrorCode::UnsafeExport);
        }
        if format == LocalFormat::Svg && self.format == format {
            return drawing::svg(session).ok_or(WebErrorCode::UnsafeExport);
        }
        let (action, fallback, result) = match format {
            LocalFormat::Vsdx if !self.left_out && !session.import_simplified() => (
                "export_vsdx",
                SceneFallbackReason::None,
                session.write_vsdx(
                    (self.format == LocalFormat::Vsdx).then_some(self.original_bytes.as_slice()),
                ),
            ),
            LocalFormat::Drawio | LocalFormat::MaktabDiagram => {
                let fb = if session.import_simplified() {
                    SceneFallbackReason::Simplified
                } else {
                    SceneFallbackReason::None
                };
                (
                    "export_drawio",
                    fb,
                    write_drawio(session).map(String::into_bytes),
                )
            }
            LocalFormat::Svg => (
                "export_svg",
                SceneFallbackReason::None,
                write_svg(session, self.active_page).map(String::into_bytes),
            ),
            _ => return Err(WebErrorCode::UnsafeExport),
        };

        match result {
            Ok(bytes) => {
                tracing::info!(
                    name: "scene.export",
                    engine = WebEngine::Rosoom.as_str(),
                    action,
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    fallback_reason = fallback.as_str(),
                    outcome = "ok",
                    "diagram exported"
                );
                Ok(bytes)
            }
            Err(err) => {
                let code = map_rosoom_err(&err);
                tracing::warn!(
                    name: "scene.export",
                    engine = WebEngine::Rosoom.as_str(),
                    action,
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "failed",
                    code = code.as_str(),
                    "diagram export failed"
                );
                Err(code)
            }
        }
    }

    fn close(&mut self) {
        self.doc = None;
        self.original_bytes.clear();
        self.source_digest = [0; 32];
        self.active_page = 0;
        self.active_layer = ActiveLayer::default();
        self.rev = 0;
        self.forget_pictures();
        self.line = None;
        self.moved.forget();
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
        self.refusal = None;
        self.svg_fonts_epoch = 0;
        self.typing = None;
        self.asked.clear();
        self.saved_plain.clear();
        self.look = None;
        self.text_open = None;
    }

    fn studio_ask(&mut self, ask: &StudioAsk, _bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        let StudioAsk::Layers { page } = *ask else {
            return Err(WebErrorCode::Unsupported);
        };
        match self.doc.as_ref().ok_or(WebErrorCode::Conflict)? {
            RosoomDoc::Editable(session) => {
                rosoom_layers::view(session, page, self.active_layer).map(StudioView::Layers)
            }
            RosoomDoc::ReadOnly(_) => Err(WebErrorCode::Permission),
        }
    }

    fn scene_inspect(&self) -> Result<SceneReply, WebErrorCode> {
        Ok(SceneReply::Diagram(self.summary()?))
    }

    fn exported(&mut self, format: LocalFormat) {
        if let (true, Some(RosoomDoc::Editable(session))) =
            (format != LocalFormat::Svg, self.doc.as_ref())
        {
            self.saved_plain = session.plain_labels();
        }
    }

    fn scene_losses(&self, rtl: bool) -> Result<String, WebErrorCode> {
        if let (LocalFormat::Vsdx, Some(RosoomDoc::Editable(session))) =
            (self.format, self.doc.as_ref())
        {
            return Ok(session.visio_losses(Some(&self.original_bytes), 0, rtl));
        }
        let loses = match self.doc.as_ref() {
            Some(RosoomDoc::Editable(session)) => {
                !(session.plain_labels()).is_subset(&self.saved_plain)
            }
            _ => false,
        };
        Ok(match (loses, rtl) {
            (false, _) => "",
            (true, false) => "• Part of the formatting of the text you edited",
            (true, true) => "• جزء من تنسيق النص الذي عدّلته",
        }
        .to_owned())
    }

    fn scene_edit_text(
        &mut self,
        target: Option<SceneTarget>,
    ) -> Result<Option<TextStyle>, WebErrorCode> {
        self.text_open = None;
        let (Some(target), Some(RosoomDoc::Editable(session))) = (target, self.doc.as_ref()) else {
            return Ok(None);
        };
        let pages = session.pages();
        if is_mute(pages, target) {
            return Ok(None);
        }
        let (label, rtl) = label_of(pages, target).ok_or(WebErrorCode::Conflict)?;
        let rtl = rosoom_core::edit::label_rtl(rtl, label);
        let (page, letters) = match target {
            SceneTarget::Node { page, node } => (page, Lettering::Shape(node)),
            SceneTarget::Edge { page, edge } => (page, Lettering::Line(edge, None)),
            SceneTarget::Shape { .. } => return Err(WebErrorCode::Unsupported),
        };
        let page = &pages[page as usize];
        // Where the engine puts a label is its own business: let it place one.
        let lowered = only_label(page, target)
            .lower()
            .map_err(|e| map_rosoom_err(&e))?;
        let (text, at) =
            find_probe(&lowered.items, Transform::identity()).ok_or(WebErrorCode::Conflict)?;
        let mut text = text.clone();
        // Formatting inside the label counts when all of it has the same.
        if let Some(face) = page.typeface(letters) {
            text.size = face.size;
            text.bold = face.bold;
            text.italic = face.italic;
            text.underline = face.underline;
        }
        // Use the same ink as the summary for the actual label. The short
        // placement probe can cover a different part of a layered drawing.
        let own = text.runs.first().and_then(|run| run.color);
        if let Some(own) = own.filter(|own| text.runs.iter().all(|r| r.color == Some(*own))) {
            text.color = own;
        } else if let Some(&shown) = page.plain_inks().get(&letters) {
            text.color = shown;
        }
        let mut style = style_of(target, &text, at)?;
        style.rtl = rtl;
        self.text_open = Some(target);
        Ok(Some(style))
    }

    fn scene_line(&mut self, ask: &LineAsk) -> Result<Option<LineView>, WebErrorCode> {
        let line = self.known_line(ask.page, ask.edge);
        let Some(RosoomDoc::Editable(session)) = &self.doc else {
            return Err(WebErrorCode::Permission);
        };
        Ok(line.map(|line| Hand::new(session, &line, ask.pixel).view(ask, &self.moved)))
    }

    fn scene_hit_test(
        &self,
        page_or_slide: u64,
        point: ScenePoint,
    ) -> Result<Option<SceneTarget>, WebErrorCode> {
        let Some(RosoomDoc::Editable(session)) = self.doc.as_ref() else {
            return Ok(None);
        };
        let page_idx = usize::try_from(page_or_slide).map_err(|_| WebErrorCode::BadFrame)?;
        Ok(session
            .hit_test_node(page_idx, point.x(), point.y())
            .map(|node| SceneTarget::Node {
                page: page_idx as u32,
                node,
            }))
    }

    fn scene_render_page(
        &mut self,
        page: u32,
        view: Viewport,
        trial: Option<&SceneTrial>,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        self.as_tried(trial, page, |session, is_trial| {
            if !is_trial {
                session.active_page = page as usize;
            }
            session.render_page_internal(page as usize, view, limits, fonts)
        })
    }

    fn scene_render_tile(
        &mut self,
        page: u32,
        view: Viewport,
        picture: u32,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let _ = checked_len(view.w, view.h, limits.max_surface_px)?;
        // All parts have the same page, so it is prepared once.
        self.shown = None;
        let state = self.page_state(page as usize, fonts);
        let is_same = |kept: &Picture| kept.state == state && !kept.is_trial;
        let kept = match self.newer.take().filter(is_same) {
            Some(kept) => kept.page,
            None => self.lowered_page(page as usize)?,
        };
        // Whether something is missing is said of the picture that shows all of it.
        let partial = self.last_partial;
        let surface = self.render_lowered(&kept, view, true);
        self.last_partial = partial;
        self.newer = Some(Picture {
            number: picture,
            page: kept,
            state,
            is_trial: false,
        });
        surface
    }

    fn scene_redraw(
        &mut self,
        ask: &Redraw,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Option<Changed>, WebErrorCode> {
        // A picture that did not get on screen is forgotten: what it had changed is changed
        // again now, or back.
        if let Some(newer) = self.newer.take().filter(|newer| newer.number == ask.base) {
            self.shown = Some(newer);
        }
        let state = self.page_state(ask.page as usize, fonts);
        let is_base = |shown: &Picture| {
            // Other fonts change letters everywhere.
            shown.number == ask.base && (shown.state.1, shown.state.3) == (state.1, state.3)
        };
        if !self.shown.as_ref().is_some_and(is_base) {
            self.forget_pictures();
            return Ok(None);
        }
        let (page, is_trial) =
            self.as_tried(ask.trial.as_deref(), ask.page, |session, is_trial| {
                Ok((session.lowered_page(ask.page as usize)?, is_trial))
            })?;
        let redrawn = self.redrawn(&page, ask, limits)?;
        if redrawn.is_some() {
            self.newer = Some(Picture {
                number: ask.picture,
                page,
                state,
                is_trial,
            });
        } else {
            self.forget_pictures();
        }
        Ok(redrawn)
    }
}
#[path = "../../open-formats/drawing.rs"]
mod drawing;
