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

use crate::dispatch::EngineSession;
use crate::fonts::{sha256, FontStore};
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{checked_len, Surface};
use crate::rosoom_look;
use maktab_protocol::web::frame::{Command, Meta, Op, Point, Viewport, Window};
use maktab_protocol::web::patch::{
    Affinity, Node, Patch, PatchStatus, Role, Selection, TextPoint, MAX_NODE_TEXT_BYTES,
    MAX_PATCH_NODES,
};
use maktab_protocol::web::scene::{
    DiagramEdgeSummary, DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary, DiagramSummary,
    SceneAngle, SceneFallbackReason, SceneOp, ScenePoint, ScenePort, SceneRect, SceneReply,
    SceneTarget, TextPlace, TextStyle, TypeJoin, MAX_DIAGRAM_PAGES, MAX_EDGE_POINTS,
    MAX_SCENE_NAME_BYTES, MAX_SUMMARY_EDGES, MAX_SUMMARY_NODES,
};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use rosoom_core::edit::{DiagramPage, DiagramSession, NodeKind, Port};
use rosoom_core::write::{write_drawio, write_svg};
use rosoom_core::{Box2, Document, Item, SvgFonts, Transform};
use rosoom_render::{render_surface, FontRegistry, LocalText};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const DEFAULT_WIDTH: f32 = 1200.0;
const DEFAULT_HEIGHT: f32 = 800.0;
/// Free space the engine keeps around the label of a node, in page pixels.
const LABEL_INSET: f32 = 6.0;

enum RosoomDoc {
    Editable(DiagramSession),
    ReadOnly(Document),
}

/// Stateful Rosoom diagram session inside the dedicated `rosoom` worker.
pub struct RosoomSession {
    format: LocalFormat,
    original_bytes: Vec<u8>,
    source_digest: [u8; 32],
    doc: Option<RosoomDoc>,
    active_page: usize,
    rev: u32,
    dirty: bool,
    last_partial: bool,
    /// Too large to edit: open for viewing only.
    too_large: bool,
    /// Parts of a too large diagram that could not be shown.
    left_out: bool,
    svg_fonts_epoch: u32,
    registered_epoch: u32,
    /// The label the last edit typed, while its undo step can still take more typing.
    typing: Option<Typing>,
    /// The label the shell shows itself, because the caret is in it.
    text_open: Option<SceneTarget>,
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

fn to_port(port: ScenePort) -> Port {
    match port {
        ScenePort::North => Port::North,
        ScenePort::South => Port::South,
        ScenePort::East => Port::East,
        ScenePort::West => Port::West,
        ScenePort::Center => Port::Center,
    }
}

fn from_port(port: Port) -> ScenePort {
    match port {
        Port::North => ScenePort::North,
        Port::South => ScenePort::South,
        Port::East => ScenePort::East,
        Port::West => ScenePort::West,
        Port::Center => ScenePort::Center,
    }
}

pub(crate) fn map_rosoom_err(err: &impl core::fmt::Display) -> WebErrorCode {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("limit")
        || msg.contains("exceed")
        || msg.contains("budget")
        || msg.contains("too large")
        || msg.contains("too deep")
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

impl Default for RosoomSession {
    fn default() -> Self {
        Self::new(no_clock)
    }
}

impl RosoomSession {
    /// Open a `.drawio` file for editing. One that is too large to edit is opened for
    /// viewing instead, whole if it can be, else with the pages and shapes that fit.
    fn open_drawio(&mut self, bytes: &[u8]) -> anyhow::Result<RosoomDoc> {
        let err = match DiagramSession::from_drawio(bytes) {
            Ok(session) => return Ok(RosoomDoc::Editable(session)),
            Err(err) => err,
        };
        if map_rosoom_err(&err) != WebErrorCode::Limit {
            return Err(err);
        }
        let shown = match rosoom_core::parse(bytes) {
            Ok(doc) => (doc, false),
            Err(_) => match crate::rosoom_fit::show_what_fits(bytes) {
                Some(shown) => shown,
                None => return Err(err),
            },
        };
        self.too_large = true;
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
            rev: 0,
            dirty: false,
            last_partial: false,
            too_large: false,
            left_out: false,
            svg_fonts_epoch: 0,
            registered_epoch: 0,
            typing: None,
            text_open: None,
            clock,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"rosoom-v2");
        buf.extend_from_slice(self.format.as_str().as_bytes());
        buf.extend_from_slice(&self.source_digest);
        buf.extend_from_slice(&(self.active_page as u32).to_le_bytes());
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
                    }
                    buf.extend_from_slice(&(page.edges.len() as u32).to_le_bytes());
                    for edge in &page.edges {
                        buf.extend_from_slice(&edge.id.to_le_bytes());
                        if let Some((nid, p)) = edge.from_node {
                            buf.push(1);
                            buf.extend_from_slice(&nid.to_le_bytes());
                            buf.push(from_port(p).wire());
                        } else {
                            buf.push(0);
                        }
                        if let Some((nid, p)) = edge.to_node {
                            buf.push(1);
                            buf.extend_from_slice(&nid.to_le_bytes());
                            buf.push(from_port(p).wire());
                        } else {
                            buf.push(0);
                        }
                        buf.push(u8::from(edge.orthogonal));
                        buf.extend_from_slice(&(edge.label.len() as u32).to_le_bytes());
                        buf.extend_from_slice(edge.label.as_bytes());
                        buf.push(match edge.rtl {
                            None => 0,
                            Some(false) => 1,
                            Some(true) => 2,
                        });
                        rosoom_look::hash_edge(&mut buf, edge);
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

    /// Apply `op`. `typing` is what the edit before it typed.
    fn edit(&mut self, op: &Op, typing: Option<Typing>) -> Result<Patch, WebErrorCode> {
        let started = (self.clock)();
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
                        let id = session
                            .add_node(
                                p,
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
                    SceneOp::Move {
                        target: SceneTarget::Node { page, node },
                        delta,
                    } => {
                        session
                            .move_node(*page as usize, *node, delta.dx(), delta.dy())
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(*node)
                    }
                    SceneOp::Resize {
                        target: SceneTarget::Node { page, node },
                        bounds,
                    } => {
                        session
                            .resize_node(
                                *page as usize,
                                *node,
                                Box2::new(bounds.x(), bounds.y(), bounds.w(), bounds.h()),
                            )
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(*node)
                    }
                    SceneOp::Rotate {
                        target: SceneTarget::Node { page, node },
                        angle,
                    } => {
                        session
                            .rotate_node(*page as usize, *node, angle.degrees())
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(*node)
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
                        let (now, rtl) =
                            label_of(session.pages(), target).ok_or(WebErrorCode::Conflict)?;
                        let next = edit.apply(now)?;
                        let rtl = edit.rtl.or(rtl);
                        // Typing goes on in the undo step it started: that step is taken
                        // back first, so one Undo later brings the old label back whole.
                        let joins = edit.join != TypeJoin::New
                            && typing.is_some_and(|now| now.step && now.place == edit.place);
                        let undone = joins && session.undo();
                        let step = label_of(session.pages(), target) != Some((next.as_str(), rtl));
                        if step {
                            if let Err(code) = set_label(session, target, next, rtl) {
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
                        Some(target.semantic_id())
                    }
                    SceneOp::Format { target, change } => {
                        rosoom_look::format(session, *target, change)?;
                        Some(target.semantic_id())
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
                    SceneOp::Connect {
                        from,
                        to,
                        orthogonal,
                        label,
                    } => {
                        if from.page != to.page {
                            return Err(WebErrorCode::Conflict);
                        }
                        let id = session
                            .add_edge(
                                from.page as usize,
                                (from.node, to_port(from.port)),
                                (to.node, to_port(to.port)),
                                *orthogonal,
                                label.clone(),
                            )
                            .map_err(|e| map_rosoom_err(&e))?;
                        Some(id)
                    }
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
            _ => return Err(WebErrorCode::Unsupported),
        };

        self.rev = self.rev.saturating_add(match &op.command {
            Command::SceneOp(op) => op.steps(),
            _ => 1,
        });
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
                        || !parsed.external.is_empty(),
                    can_undo: false,
                    can_redo: false,
                    dirty: false,
                    too_large: self.too_large,
                    pages,
                })
            }
        }
    }

    fn render_page_internal(
        &mut self,
        page_idx: usize,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        let _ = checked_len(view.w, view.h, limits.max_surface_px)?;
        register_fonts(fonts, &mut self.registered_epoch);

        // If standalone SVG was opened before Base fonts finished installing, reparse with SvgFonts.
        if self.format == LocalFormat::Svg && self.svg_fonts_epoch != fonts.epoch() {
            if let Some(svg_fonts) = build_svg_fonts(fonts) {
                if let Ok(parsed) = svg_fonts.parse(&self.original_bytes) {
                    self.doc = Some(RosoomDoc::ReadOnly(parsed));
                    self.svg_fonts_epoch = fonts.epoch();
                }
            }
        }

        let (mut lowered_page, needs_paper) =
            match self.doc.as_ref().ok_or(WebErrorCode::Conflict)? {
                RosoomDoc::Editable(session) => {
                    let page = session
                        .pages()
                        .get(page_idx)
                        .or_else(|| session.pages().first())
                        .ok_or(WebErrorCode::Conflict)?;
                    let mut page = Cow::Borrowed(page);
                    // The shell shows the label the caret is in.
                    match self.text_open {
                        Some(SceneTarget::Node { page: at, node }) if at as usize == page_idx => {
                            for n in &mut page.to_mut().nodes {
                                if n.id == node {
                                    n.label.clear();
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
                    (
                        page.lower().map_err(|e| map_rosoom_err(&e))?,
                        page.background_color().is_none(),
                    )
                }
                RosoomDoc::ReadOnly(doc) => (
                    doc.pages
                        .get(page_idx)
                        .or_else(|| doc.pages.first())
                        .ok_or(WebErrorCode::Conflict)?
                        .clone(),
                    true,
                ),
            };

        // The renderer normally fills the entire viewport white. Keep that default
        // only inside the page. Explicit draw.io backgrounds are already lowered.
        // This temporary display list is never used for saving or SVG export.
        if needs_paper {
            let bounds = Box2::new(0., 0., lowered_page.width, lowered_page.height);
            for mut paper in
                rosoom_core::preset("rect", bounds, &[]).map_err(|e| map_rosoom_err(&e))?
            {
                paper.stroke = None;
                paper.recolor([255; 4]);
                lowered_page
                    .items
                    .insert(0, rosoom_core::Item::Shape(paper));
            }
        }

        let scale = f32::from_bits(
            ((f64::from(view.scale) / f64::from(Viewport::UNIT_SCALE)) as f32).to_bits(),
        );
        if !scale.is_finite() || scale <= 0.0 || scale > 64.0 {
            return Err(WebErrorCode::BadFrame);
        }
        let tr = Transform::from_row(scale, 0.0, 0.0, scale, -(view.x as f32), -(view.y as f32));
        if !tr.is_valid() {
            return Err(WebErrorCode::BadFrame);
        }

        let cancel = Arc::clone(&self.cancel);
        let preview = render_surface(
            &lowered_page,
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
    let mut nodes = Vec::with_capacity(page.nodes.len().min(MAX_SUMMARY_NODES));
    for node in page.nodes.iter().take(MAX_SUMMARY_NODES) {
        nodes.push(DiagramNodeSummary {
            id: node.id,
            kind: from_node_kind(node.kind),
            bounds: SceneRect::new(node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h)?,
            angle: SceneAngle::new(node.rotation_deg)?,
            label: node.label.clone(),
            rtl: node.rtl,
            locked: node.locked,
            look: rosoom_look::of_node(page, node),
        });
    }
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
            look: rosoom_look::of_edge(page, edge),
        });
    }
    Ok(DiagramPageSummary {
        index: p_idx as u32,
        name: clip_utf8(&page.name, MAX_SCENE_NAME_BYTES),
        width_bits: page.width.max(1.0).to_bits(),
        height_bits: page.height.max(1.0).to_bits(),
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
        self.rev = 0;
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
        self.svg_fonts_epoch = 0;

        let opened = match format {
            LocalFormat::Drawio => self.open_drawio(bytes),
            LocalFormat::MaktabDiagram => {
                if bytes.is_empty() {
                    DiagramSession::new_blank(DEFAULT_WIDTH, DEFAULT_HEIGHT)
                        .map(RosoomDoc::Editable)
                } else if looks_like_drawio(bytes) {
                    self.open_drawio(bytes)
                } else {
                    rosoom_core::parse(bytes).map(RosoomDoc::ReadOnly)
                }
            }
            LocalFormat::Svg => rosoom_core::parse(bytes).map(RosoomDoc::ReadOnly),
            _ => return Err(WebErrorCode::Unsupported),
        };

        match opened {
            Ok(doc) => {
                let fallback = match &doc {
                    RosoomDoc::Editable(s) if s.import_simplified() => {
                        SceneFallbackReason::Simplified
                    }
                    RosoomDoc::ReadOnly(parsed) if self.left_out || !parsed.external.is_empty() => {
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
                let code = map_rosoom_err(&err);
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

    fn create(&mut self, _rtl: bool) -> Result<Meta, WebErrorCode> {
        let started = (self.clock)();
        self.cancel.store(false, Ordering::SeqCst);
        let session = DiagramSession::new_blank(DEFAULT_WIDTH, DEFAULT_HEIGHT)
            .map_err(|e| map_rosoom_err(&e))?;
        self.format = LocalFormat::Drawio;
        self.original_bytes.clear();
        self.source_digest = [0; 32];
        self.doc = Some(RosoomDoc::Editable(session));
        self.active_page = 0;
        self.rev = 0;
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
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
        let done = self.edit(op, typing);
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
                action = if format == LocalFormat::Svg {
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

        let (action, fallback, result) = match format {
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
        self.rev = 0;
        self.dirty = false;
        self.last_partial = false;
        self.too_large = false;
        self.left_out = false;
        self.svg_fonts_epoch = 0;
        self.typing = None;
        self.text_open = None;
    }

    fn scene_inspect(&self) -> Result<SceneReply, WebErrorCode> {
        Ok(SceneReply::Diagram(self.summary()?))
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
        let (label, rtl) = label_of(pages, target).ok_or(WebErrorCode::Conflict)?;
        let rtl = rosoom_core::edit::label_rtl(rtl, label);
        let rect = |b: Box2| SceneRect::new(b.x, b.y, b.w, b.h);
        let mut style = match target {
            SceneTarget::Node { page, node } => {
                let node = pages[page as usize]
                    .nodes
                    .iter()
                    .find(|n| n.id == node)
                    .ok_or(WebErrorCode::Conflict)?;
                let mut style = TextStyle::new(
                    target,
                    rect(node.bounds)?,
                    SceneAngle::new(node.rotation_deg)?,
                    node.font_size,
                )?;
                style.inset = ScenePoint::new(LABEL_INSET, LABEL_INSET)?;
                style.color = node.text_color;
                style.bold = node.headline;
                style
            }
            SceneTarget::Edge { page, edge } => {
                // Where the engine puts the label is its own business: let it place one.
                let mut only = pages[page as usize].clone();
                only.edges.retain(|e| e.id == edge);
                for n in &mut only.nodes {
                    n.label.clear();
                }
                for e in &mut only.edges {
                    "x".clone_into(&mut e.label);
                }
                let lowered = only.lower().map_err(|e| map_rosoom_err(&e))?;
                let Some(Item::Text(text)) = lowered.items.last() else {
                    return Err(WebErrorCode::Conflict);
                };
                let mut style =
                    TextStyle::new(target, rect(text.bounds)?, SceneAngle::new(0.0)?, text.size)?;
                style.color = text.color;
                style
            }
            SceneTarget::Shape { .. } => return Err(WebErrorCode::Unsupported),
        };
        style.rtl = rtl;
        self.text_open = Some(target);
        Ok(Some(style))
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
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        self.active_page = page as usize;
        self.render_page_internal(page as usize, view, limits, fonts)
    }
}
