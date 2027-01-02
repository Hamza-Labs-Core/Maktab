//! Browser glue between the worker supervisor and a real module worker.
//!
//! This file performs the steps the sans-I/O state machines ask for and nothing else:
//! it starts and terminates workers from pinned paths, posts headers with transferred
//! copies, arms watchdogs, reads and writes the public pack cache and draws frames.
//! Exception text, stacks and message contents never reach telemetry: every browser
//! failure is reduced to a fixed fault kind.

use crate::compositor::{self, CachedTile, SharpSize};
use crate::font_cache::{
    fetch_pack, IdbPackStore, LoadAction, PackLoader, PackSource, ReleaseManifest,
};
use crate::graphemes::diff_edit;
use crate::jadawel::queue::{NavKind, NavRequest};
use crate::nosos::fit::{most_scale, Fit};
use crate::recovery::DocSource;
use crate::supervisor::{
    apply_text_ops, replay_text, split_text_edit, Arrived, EngineStatus, Fault, HostAction, Stage,
    StudioTopic, WorkerSupervisor,
};
use crate::wathaeq::{TileCache, TileCacheKey};
use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use leptos::prelude::{request_animation_frame, set_timeout};
use maktab_protocol::web::frame::{
    CaretRequest, CaretView, Command, FrameMeta, Op, PdfEdit, PixelMode, Viewport,
    MAX_COMMAND_TEXT_BYTES, MAX_HEADER_BYTES,
};
use maktab_protocol::web::line::{LineAsk, LineView};
use maktab_protocol::web::pack::FaceFamily;
use maktab_protocol::web::patch::{Patch, PatchStatus};
use maktab_protocol::web::pdf::{
    PageSlotId, PageSummary, PdfDocumentSummary, PdfSearchQuery, PdfSearchResults, PdfTileRequest,
    UnlockInput,
};
use maktab_protocol::web::scene::{
    AudienceEvent, AudienceNavIntent, DeckSummary, DiagramSummary, SceneOp, ScenePoint,
    SceneTarget, SceneTrial, SlideDetail, TextStyle,
};
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, GridEdge, GridEdit, GridHit, GridPatch, GridViewport, SheetId, SheetRange,
    WorkbookSummary,
};
use maktab_protocol::web::studio::{StudioAsk, StudioEdit, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Event, FontFace, HtmlCanvasElement, ImageBitmap, MediaQueryList, MessageEvent, MessagePort,
    ResizeObserver, Worker, WorkerOptions, WorkerType,
};
use zeroize::Zeroize;

/// Element identifiers owned by the engine panel.
pub const CANVAS_ID: &str = "engineCanvas";
/// A diagram that rests, in all pixels of the screen. It is seen instead of [`CANVAS_ID`]
/// once it is complete, and is hidden with the next picture there.
pub const SHARP_ID: &str = "engineSharp";
pub const SEMANTICS_ID: &str = "engineSemantics";

/// Furthest the view scrolls, in document pixels. Far past any page the engine lays out.
const MAX_SCROLL: i32 = 4_000_000;

/// Surface used when the canvas has not been laid out yet.
const FALLBACK_SURFACE: (u32, u32) = (640, 160);

/// Something the engine told the shell about the document itself. Unlike
/// [`EngineView`] these carry document content and are never logged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineEvent {
    /// Where the caret and the selection are, for the question with this number.
    View(u32, Box<CaretView>),
    ViewFailed(u32, WebErrorCode),
    /// The selected text.
    Copied(u32, String),
    /// The worker acknowledged edits. `idle` when none is left in flight or queued.
    Advanced {
        idle: bool,
        /// Announce the table only after the shell has synchronized this revision.
        table_created: bool,
    },
    /// The worker refused an edit and left the document as it was.
    Rejected(WebErrorCode),
    /// The document as a file, written by the engine.
    Exported(Vec<u8>),
    ExportFailed(WebErrorCode),
}

/// Events delivered from the engine host to Wathaeq viewer state.
#[derive(Clone, Debug)]
pub enum PdfHostEvent {
    Document(PdfDocumentSummary),
    InspectFailed(WebErrorCode),
    PageMeta {
        index: u32,
        page: PageSummary,
    },
    PageMetaFailed(WebErrorCode),
    Search(PdfSearchResults),
    Patch(Patch),
    EditRejected(WebErrorCode),
    UnlockFailed(WebErrorCode),
    TileCacheStats {
        live_bytes: usize,
        peak_bytes: usize,
        hits: u64,
        tiles_drawn: u64,
    },
    TileDiscarded,
    /// The page in view cannot be shown, or parts of it cannot (`partly`). What is missing is
    /// empty, and the canvas has the size of the page.
    PageFailed {
        partly: bool,
    },
    Exported {
        format: LocalFormat,
        bytes: Vec<u8>,
    },
    ExportFailed(WebErrorCode),
    WorkerRestarted,
}

/// Events delivered from the engine host to Jadawel grid and formula-bar state.
#[derive(Clone, Debug)]
pub enum SheetHostEvent {
    Workbook(WorkbookSummary),
    Grid(GridPatch),
    /// Where click `id` landed, if anywhere.
    Hit {
        id: u32,
        hit: Option<GridHit>,
    },
    Cell(CellDetail),
    Clipboard(u32, Option<String>),
    Edge(GridEdge),
    NavFailed {
        jump: bool,
        nav_epoch: u32,
        nav_seq: u64,
    },
    EditRejected(WebErrorCode),
    Exported {
        format: LocalFormat,
        bytes: Vec<u8>,
    },
    ExportFailed(WebErrorCode),
    Conflict,
    WorkerRestarted,
    CanvasResized {
        width_px: u32,
        height_px: u32,
    },
}

/// Events delivered from the engine host to Rosoom / Shara2e7 scene & presenter state.
#[derive(Clone, Debug)]
pub enum SceneHostEvent {
    Diagram(DiagramSummary),
    Deck(DeckSummary),
    SlideDetail {
        rev: u32,
        detail: SlideDetail,
    },
    SlideDetailFailed {
        slide: u64,
        code: WebErrorCode,
    },
    /// The document opened, but the editing tools could not load for it.
    InspectFailed(WebErrorCode),
    Hit(Option<SceneTarget>),
    /// How the text the caret is in is drawn, or that it is not there any more.
    TextStyle(Option<TextStyle>),
    /// What can be taken hold of on the selected connector.
    Line {
        rev: u32,
        view: Option<Box<LineView>>,
        is_last: bool,
    },
    /// What the file would lose if it was saved in `format` now, one a line.
    Losses {
        format: LocalFormat,
        losses: String,
    },
    /// The page on screen has the text the caret left.
    TextDrawn,
    /// It will not have it for now, and shows the old text.
    TextNotDrawn,
    /// The engine's fonts can be used for the text being typed.
    FontReady,
    /// The page a slide is shown on may have another size now.
    SlideRoom,
    SlideFrame {
        slide: u64,
        thumbnail: bool,
        w: u32,
        h: u32,
    },
    AudienceNav(AudienceNavIntent),
    EditRejected(WebErrorCode),
    /// The edit that would have made revision `rev` changes nothing and was not made.
    EditUnchanged {
        rev: u32,
    },
    Exported {
        format: LocalFormat,
        bytes: Vec<u8>,
    },
    ExportFailed(WebErrorCode),
    /// `held`: edits wait to be recovered or discarded. Else they are sent again.
    WorkerRestarted {
        held: bool,
    },
}

/// Events delivered from the engine host to the side panel.
#[derive(Clone, Debug)]
pub enum StudioHostEvent {
    View {
        topic: StudioTopic,
        rev: u32,
        view: Box<StudioView>,
    },
    Failed {
        topic: StudioTopic,
        code: WebErrorCode,
    },
    /// A Word document with all letters.
    Letters(Vec<u8>),
    Refused(WebErrorCode),
    Unchanged,
}

/// What the shell renders about the engine surface. It holds no document content.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineView {
    pub active: bool,
    pub status: EngineStatus,
    pub generation: u32,
    pub rev: u32,
    pub frames: u64,
    pub drafts: bool,
    pub mode: Option<PixelMode>,
    pub pack_source: Option<PackSource>,
    pub substituted: bool,
    /// Why the document is only read: it is signed, or its author restricted editing.
    pub held: Option<PatchStatus>,
    /// The frame on screen left part of a page out. The shell says so.
    pub partial: bool,
    pub in_sync: bool,
    /// The worker is ready but the shell text is not reaching it.
    pub unsynced: bool,
    /// The edit journal is almost full, or edits no longer fit: offer a checkpoint.
    pub checkpoint: bool,
    /// An edit is on its way to the worker or queued behind one. Pending edits
    /// cannot be discarded until it is acknowledged.
    pub busy: bool,
    /// The engine edits this document in place and writes it back itself. The shell
    /// then edits through the caret overlay, not through its own text surface.
    pub rich: bool,
    /// The worker sets paragraphs: headings, alignment, direction and lists.
    pub paragraphs: bool,
    /// The engine has not said yet whether it does. A Word document is taken for one that is
    /// edited, so that a press and what is typed meanwhile are not lost.
    pub opening: bool,
    /// First page line of the view, in document pixels.
    pub scroll: i32,
    /// How a page that is wider than a phone is shown.
    pub fit: Fit,
    /// Blocks of the document, as the engine last described it.
    pub blocks: u32,
}

impl Default for EngineView {
    fn default() -> Self {
        Self {
            active: false,
            status: EngineStatus::Starting,
            generation: 0,
            rev: 0,
            frames: 0,
            drafts: false,
            mode: None,
            pack_source: None,
            substituted: false,
            held: None,
            partial: false,
            in_sync: true,
            unsynced: false,
            checkpoint: false,
            busy: false,
            rich: false,
            paragraphs: false,
            opening: false,
            scroll: 0,
            fit: Fit::default(),
            blocks: 0,
        }
    }
}

struct Running {
    generation: u32,
    worker: Worker,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _error: Closure<dyn FnMut(Event)>,
    _message_error: Closure<dyn FnMut(MessageEvent)>,
}

impl Running {
    fn stop(self) {
        self.worker.set_onmessage(None);
        self.worker.set_onerror(None);
        self.worker.set_onmessageerror(None);
        self.worker.terminate();
    }
}

type CanvasObserver = (ResizeObserver, Closure<dyn FnMut(Array)>);

struct Inner {
    manifest: Option<ReleaseManifest>,
    loader: Option<PackLoader>,
    store: Option<IdbPackStore>,
    store_tried: bool,
    supervisor: Option<WorkerSupervisor>,
    running: Option<Running>,
    /// Text the worker has been sent, for text engines only.
    shadow: Option<String>,
    /// Latest committed text of the shell.
    latest: Option<String>,
    /// Text the current source opens to. With the journal it gives the worker text.
    base: Option<String>,
    /// Format and direction of the session, for a checkpoint.
    format: Option<LocalFormat>,
    rtl: bool,
    pack_source: Option<PackSource>,
    substituted: bool,
    held: Option<PatchStatus>,
    partial: bool,
    /// Vertical scroll of the view, in document pixels.
    scroll: i32,
    /// The widest page of a document, where its text starts and ends, and its pixels.
    across: [u32; 4],
    fit: Fit,
    /// Zoom, left and top edge of the picture that was asked for last, and of the one that is
    /// on the canvas.
    asked: [f64; 3],
    shown: [f64; 3],
    /// Diagram view: zoom, then the page point at the canvas's top left corner.
    scene_view: Option<(f32, f32, f32)>,
    /// The engine edits the document in place.
    rich: bool,
    /// The engine has not described the document yet, and it is one it can edit in place.
    supposed: bool,
    blocks: u32,
    on_event: Option<Rc<dyn Fn(EngineEvent)>>,
    /// A ready worker acknowledged an edit, and the shell has not been told yet.
    acked: bool,
    pdf_tile_cache: TileCache<CachedTile>,
    /// A page of a PDF is on the canvas.
    pdf_shown: bool,
    /// The size of the canvas for the page that is on its way. It is set with the first
    /// part of that page, so the page before it stays until then.
    pdf_canvas: Option<(u32, u32)>,
    /// A part of the page that was asked for last is on the canvas.
    pdf_drawn: bool,
    /// Canvas pixels for each CSS pixel, as the canvas was last measured.
    canvas_ratio: Option<f64>,
    /// Pixels of the screen for each CSS pixel, as they were then.
    screen_ratio: Option<f64>,
    /// Tells when the screen has another number of them.
    screen_query: Option<MediaQueryList>,
    /// The most pixels for a diagram that rests. Less once the browser refused so many.
    most_sharp: u32,
    pdf_cache_rev: Option<u32>,
    last_view: EngineView,
    on_view: Rc<dyn Fn(EngineView)>,
    on_pdf: Option<Rc<dyn Fn(PdfHostEvent)>>,
    on_sheet: Option<Rc<dyn Fn(SheetHostEvent)>>,
    on_scene: Option<Rc<dyn Fn(SceneHostEvent)>>,
    on_studio: Option<Rc<dyn Fn(StudioHostEvent)>>,
    /// The page has the engine's Latin and Arabic fonts.
    /// Fonts the page was given: Latin, Arabic, and bold Latin.
    faces: [bool; 3],
    active_slide: Option<u64>,
    presenter_current_slide: Option<u64>,
    presenter_next_slide: Option<u64>,
    presenter_blanked: bool,
    audience_port: Option<MessagePort>,
    canvas_observer: Option<CanvasObserver>,
    resize_scheduled: bool,
    /// Counts what may have changed the page of a slide, so that only the last one is told.
    room_changes: u32,
    /// How often that was told, and whether a change waits for it now.
    room_told: u32,
    room_waits: bool,
    /// Counts the pictures that came smaller than asked.
    soft_slides: u32,
}

/// Owner of at most one engine worker for the active document.
#[derive(Clone)]
pub struct EngineHost(Rc<RefCell<Inner>>);

fn random_session(fallback: [u8; 16]) -> [u8; 16] {
    let mut nonce = [0u8; 16];
    let filled = web_sys::window()
        .and_then(|window| window.crypto().ok())
        .is_some_and(|crypto| crypto.get_random_values_with_u8_array(&mut nonce).is_ok());
    if filled {
        nonce
    } else {
        fallback
    }
}

fn pinned_manifest() -> Result<ReleaseManifest, WebErrorCode> {
    // The launcher stores the text it fetched under the HTML integrity pin.
    let pinned = Reflect::get(&js_sys::global(), &"maktabManifest".into())
        .map_err(|_| WebErrorCode::BadVersion)?;
    let field = |name: &str| {
        Reflect::get(&pinned, &name.into())
            .ok()
            .and_then(|value| value.as_string())
            .ok_or(WebErrorCode::BadVersion)
    };
    ReleaseManifest::parse(&field("json")?, &field("sha256")?)
}

fn canvas_by_id(id: &str) -> Option<HtmlCanvasElement> {
    web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into()
        .ok()
}

fn pdf_thumbnail(
    slot: PageSlotId,
    region: maktab_protocol::web::pdf::RegionPx,
) -> Option<HtmlCanvasElement> {
    let target = canvas_by_id(&format!("pdf-thumb-{}", slot.to_hex()))?;
    target.set_width(region.width);
    target.set_height(region.height);
    target.remove_attribute("data-painted").ok()?;
    Some(target)
}

fn canvas() -> Option<HtmlCanvasElement> {
    canvas_by_id(CANVAS_ID)
}

fn hide_sharp() {
    if let Some(sharp) = canvas_by_id(SHARP_ID) {
        sharp.set_hidden(true);
    }
}

/// The outline does not show a paragraph that is gone.
fn forget_outline(document: &web_sys::Document, node: &web_sys::Element) {
    let id = node.id().replacen("engine-node-", "outline-", 1);
    if let Some(row) = document.get_element_by_id(&id) {
        row.remove();
    }
}

/// What the canvas is in.
fn stage() -> Option<web_sys::Element> {
    canvas()?.parent_element()
}

/// The canvas of a diagram starts and ends where a pixel of CSS and one of the screen do.
/// Browsers do not agree on which of the two they move a canvas to that starts between them,
/// and the sharp picture would be blurred or beside the usual one.
fn align_stage(device_ratio: f64) {
    let Some(stage) = stage().and_then(|stage| stage.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    let Some(panel) = stage.parent_element() else {
        return;
    };
    // The panel stays where it is when the stage moves in it.
    let room = panel.get_bounding_client_rect();
    let step = compositor::whole_step(device_ratio);
    let [top, left] = [room.top(), room.left()].map(|at| compositor::to_whole(at, step));
    let style = stage.style();
    let _ = style.set_property("--whole-from", &format!("{top}px 0 0 {left}px"));
    let _ = style.set_property("--whole-step", &format!("{step}px"));
}

/// Give `canvas` room for `w` by `h` pixels. Another size also clears it.
fn fit_canvas(canvas: &HtmlCanvasElement, w: u32, h: u32) {
    if canvas.width() != w {
        canvas.set_width(w);
    }
    if canvas.height() != h {
        canvas.set_height(h);
    }
}

/// Give back the memory of the sharp picture. With `keep` the canvas under it gets what is
/// on it first.
fn give_back(sharp: &HtmlCanvasElement, keep: bool) {
    if let Some(usual) = canvas().filter(|_| keep && !sharp.hidden()) {
        compositor::keep_sharp(sharp, &usual);
    }
    sharp.set_hidden(true);
    fit_canvas(sharp, 0, 0);
}

/// The canvas for a sharp picture has this size and place, or none.
/// It gets them with the first part, as they take much memory.
/// With `keep` the canvas under it gets what was on it first.
fn place_sharp(size: Option<SharpSize>, keep: bool) {
    let Some(sharp) = canvas_by_id(SHARP_ID) else {
        return;
    };
    let SharpSize { w, h, ratio, inset } = size.unwrap_or(SharpSize {
        w: 0,
        h: 0,
        ratio: 1.0,
        inset: (0.0, 0.0),
    });
    if (sharp.width(), sharp.height()) != (w, h) {
        give_back(&sharp, keep);
    }
    for (side, px) in [
        ("width", f64::from(w)),
        ("height", f64::from(h)),
        ("left", inset.0),
        ("top", inset.1),
    ] {
        let px = format!("{}px", px / ratio);
        let _ = sharp.style().set_property(side, &px);
    }
}

/// Before a part of a PDF page is drawn: the first one of a new page or place empties the
/// canvas and sets its size, in the same step.
fn begin_pdf_page(canvas: &HtmlCanvasElement, size: &mut Option<(u32, u32)>) {
    if let Some((w, h)) = size.take() {
        canvas.set_width(w);
        canvas.set_height(h);
    }
}

/// Project a bounded patch as text nodes. Nothing from a worker is parsed as markup.
/// `whole` says that the patch describes the whole document: what it does not name is gone.
fn project(patch: &Patch, whole: bool) {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };
    let Some(mirror) = document.get_element_by_id(SEMANTICS_ID) else {
        return;
    };
    let outline = document.get_element_by_id("documentOutline").filter(|_| {
        patch
            .upserts
            .iter()
            .any(|n| n.role == maktab_protocol::web::patch::Role::Paragraph)
    });
    for id in &patch.removed {
        if let Some(row) = document.get_element_by_id(&format!("outline-{id}")) {
            row.remove();
        }
        if let Some(node) = document.get_element_by_id(&format!("engine-node-{id}")) {
            node.remove();
        }
    }
    // The nodes come in the order of the document, and are read in it too.
    let mut before: Option<web_sys::Element> = None;
    for node in &patch.upserts {
        let id = format!("engine-node-{}", node.id);
        let element = match document.get_element_by_id(&id) {
            Some(element) => element,
            None => {
                let Ok(element) = document.create_element("p") else {
                    continue;
                };
                element.set_id(&id);
                let next = before.as_ref().and_then(|el| el.next_sibling());
                if mirror.insert_before(&element, next.as_ref()).is_err() {
                    continue;
                }
                element
            }
        };
        if whole {
            // What stands in between is not in the document any more, or comes later.
            let mut next = match &before {
                Some(before) => before.next_element_sibling(),
                None => mirror.first_element_child(),
            };
            while let Some(old) = next.filter(|old| !old.is_same_node(Some(&element))) {
                next = old.next_element_sibling();
                if !old.id().starts_with("engine-node-") {
                    continue;
                }
                if patch
                    .upserts
                    .iter()
                    .any(|n| old.id() == format!("engine-node-{}", n.id))
                {
                    let _ = mirror.insert_before(&element, Some(&old));
                    break;
                }
                forget_outline(&document, &old);
                old.remove();
            }
        }
        before = Some(element.clone());
        let _ = element.set_attribute("dir", if node.rtl { "rtl" } else { "ltr" });
        element.set_text_content(Some(&node.text));
        // Short paragraphs form the outline. Keep long body text in the accessible mirror.
        if let Some(list) = &outline {
            let id = format!("outline-{}", node.id);
            let row = document.get_element_by_id(&id);
            let text = node.text.trim();
            if node.role != maktab_protocol::web::patch::Role::Paragraph
                || text.is_empty()
                || text.starts_with(['•', '“', '«'])
                || text.ends_with(['.', '!', '?', '؟'])
                || text.chars().count() > 56
            {
                if let Some(row) = row {
                    row.remove();
                }
                continue;
            }
            let Some(row) = row.or_else(|| {
                let row = document.create_element("p").ok()?;
                row.set_id(&id);
                let mut next = list.first_element_child();
                while let Some(child) = &next {
                    if child
                        .id()
                        .strip_prefix("outline-")
                        .and_then(|id| id.parse::<u64>().ok())
                        .is_some_and(|id| id > node.id)
                    {
                        break;
                    }
                    next = child.next_element_sibling();
                }
                list.insert_before(&row, next.as_ref().map(|el| el.as_ref()))
                    .ok()?;
                Some(row)
            }) else {
                continue;
            };
            let _ = row.set_attribute("dir", "auto");
            row.set_text_content(Some(&node.text));
        }
    }
    // Neither is anything that is left after the last one.
    while let Some(old) = before
        .as_ref()
        .filter(|_| whole)
        .and_then(web_sys::Element::next_element_sibling)
        .filter(|old| old.id().starts_with("engine-node-"))
    {
        forget_outline(&document, &old);
        old.remove();
    }
}

fn clear_surface() {
    if let Some(list) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("documentOutline"))
    {
        list.set_text_content(None);
    }
    if let Some(mirror) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(SEMANTICS_ID))
    {
        mirror.set_text_content(None);
    }
    if let Some(canvas) = canvas() {
        // Assigning the width resets the backing store.
        canvas.set_width(canvas.width());
    }
    hide_sharp();
}

impl EngineHost {
    pub fn new(on_view: impl Fn(EngineView) + 'static) -> Self {
        let host = Self(Rc::new(RefCell::new(Inner {
            manifest: None,
            loader: None,
            store: None,
            store_tried: false,
            supervisor: None,
            running: None,
            shadow: None,
            latest: None,
            base: None,
            format: None,
            rtl: false,
            pack_source: None,
            substituted: false,
            held: None,
            partial: false,
            scroll: 0,
            across: [0; 4],
            fit: Fit::default(),
            asked: [1.0, 0.0, 0.0],
            shown: [1.0, 0.0, 0.0],
            scene_view: None,
            rich: false,
            supposed: false,
            blocks: 0,
            on_event: None,
            acked: false,
            pdf_tile_cache: TileCache::default(),
            pdf_shown: false,
            pdf_canvas: None,
            pdf_drawn: false,
            canvas_ratio: None,
            screen_ratio: None,
            screen_query: None,
            most_sharp: compositor::MAX_SHARP_PX,
            pdf_cache_rev: None,
            last_view: EngineView::default(),
            on_view: Rc::new(on_view),
            on_pdf: None,
            on_sheet: None,
            on_scene: None,
            on_studio: None,
            faces: [false; 3],
            active_slide: None,
            presenter_current_slide: None,
            presenter_next_slide: None,
            presenter_blanked: false,
            audience_port: None,
            canvas_observer: None,
            resize_scheduled: false,
            room_changes: 0,
            room_told: 0,
            room_waits: false,
            soft_slides: 0,
        })));
        host.listen("visibilitychange", true, |host| {
            let visible = web_sys::window()
                .and_then(|window| window.document())
                .is_none_or(|document| !document.hidden());
            if visible && host.is_on_another_screen() {
                // Before it draws, or it would draw twice.
                host.measure();
            }
            let actions = host.with_supervisor(|supervisor| supervisor.set_visible(visible));
            host.run(actions, None);
            if !visible {
                // What is drawn again for it is drawn when somebody sees it.
                let actions = host.drop_sharp(false);
                host.run(actions, None);
            }
        });
        host.listen("resize", false, EngineHost::measure);
        // Who moved the window to another screen comes back to it.
        host.listen("focus", false, |host| {
            if host.is_on_another_screen() {
                host.measure();
            }
        });
        host.watch_screen();
        host
    }

    /// One page-lifetime listener that does not keep the host alive.
    fn listen(&self, event: &str, on_document: bool, handler: fn(&EngineHost)) {
        let weak = Rc::downgrade(&self.0);
        let listener = Closure::<dyn FnMut()>::new(move || {
            if let Some(inner) = weak.upgrade() {
                handler(&EngineHost(inner));
            }
        });
        let Some(window) = web_sys::window() else {
            return;
        };
        let function = listener.as_ref().unchecked_ref();
        let _ = if on_document {
            window
                .document()
                .map(|document| document.add_event_listener_with_callback(event, function))
        } else {
            Some(window.add_event_listener_with_callback(event, function))
        };
        listener.forget();
    }

    /// Measure again when the window goes to a screen with other pixels: its size in CSS
    /// pixels stays, and nothing else would tell.
    fn watch_screen(&self) {
        let Some(window) = web_sys::window() else {
            return;
        };
        let query = format!("(resolution: {}dppx)", window.device_pixel_ratio());
        let query = window.match_media(&query).ok().flatten();
        let before = std::mem::replace(&mut self.0.borrow_mut().screen_query, query.clone());
        if let Some(before) = before {
            // It would tell again when the window comes back.
            before.set_onchange(None);
        }
        let Some(query) = query else {
            return;
        };
        let weak = self.weak();
        let moved = Closure::once_into_js(move || {
            if let Some(inner) = weak.upgrade() {
                let host = EngineHost(inner);
                host.measure();
                host.watch_screen();
            }
        });
        query.set_onchange(Some(moved.unchecked_ref()));
    }

    /// Whether the screen has other pixels than when it was measured, and the browser did not
    /// say so: it may not know the query, or not find an odd number like 1.100000023 again.
    fn is_on_another_screen(&self) -> bool {
        let now = web_sys::window().map(|window| window.device_pixel_ratio());
        let before = self.0.borrow().screen_ratio;
        let is_another = before.is_some() && before != now;
        if is_another {
            self.watch_screen();
        }
        is_another
    }

    fn weak(&self) -> Weak<RefCell<Inner>> {
        Rc::downgrade(&self.0)
    }

    fn with_supervisor(
        &self,
        act: impl FnOnce(&mut WorkerSupervisor) -> Vec<HostAction>,
    ) -> Vec<HostAction> {
        self.0
            .borrow_mut()
            .supervisor
            .as_mut()
            .map(act)
            .unwrap_or_default()
    }

    fn publish(&self) {
        // On the canvas itself and not in the view: nothing in the shell depends on it, so a
        // frame does not make the shell render twice.
        if let Some(canvas) = canvas() {
            let inner = self.0.borrow();
            let painting = inner
                .supervisor
                .as_ref()
                .is_some_and(WorkerSupervisor::is_painting);
            let _ = canvas.set_attribute("data-painting", if painting { "true" } else { "false" });
        }
        let pages = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            // Once the engine says it edits the document in place, that holds for the
            // session, also while a restarted worker has not described it again.
            if let Some(meta) = inner.supervisor.as_ref().and_then(WorkerSupervisor::meta) {
                inner.rich = inner.latest.is_none()
                    && matches!(inner.format, Some(LocalFormat::Docx | LocalFormat::Odt))
                    && meta.editable
                    && Some(meta.format) == inner.format;
                let first = std::mem::replace(&mut inner.supposed, false);
                inner.blocks = meta.blocks;
                std::mem::replace(&mut inner.across, meta.across) != meta.across || first
            } else {
                false
            }
        };
        if pages {
            // Now it can be fitted, before anything of it is drawn.
            self.measure();
        }
        let (view, notify) = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            let view = match inner.supervisor.as_ref() {
                Some(supervisor) => {
                    let in_sync = inner.shadow == inner.latest;
                    let drafts = !supervisor.drafts().is_empty();
                    let opening = inner.supposed && !supervisor.status().is_terminal();
                    // Only a ready worker that still misses shell text is out of sync:
                    // while it starts or recovers, edits are simply waiting.
                    let unsynced = !in_sync
                        && inner.latest.is_some()
                        && supervisor.status() == EngineStatus::Ready;
                    EngineView {
                        active: true,
                        status: supervisor.status(),
                        generation: supervisor.generation(),
                        rev: supervisor.rev(),
                        frames: supervisor.ledger().presented(),
                        drafts,
                        mode: supervisor.caps().map(|caps| caps.pixel),
                        pack_source: inner.pack_source,
                        substituted: inner.substituted,
                        held: inner.held,
                        partial: inner.partial,
                        in_sync,
                        unsynced,
                        busy: !supervisor.is_idle(),
                        rich: inner.rich || opening,
                        paragraphs: supervisor.sets_paragraphs(),
                        opening,
                        blocks: inner.blocks,
                        scroll: inner.scroll,
                        fit: inner.fit,
                        checkpoint: inner.latest.is_some()
                            && inner.format.is_some()
                            && supervisor.status() == EngineStatus::Ready
                            && (supervisor.journal().needs_checkpoint() || (unsynced && !drafts)),
                    }
                }
                None => EngineView::default(),
            };
            if inner.last_view == view {
                return;
            }
            inner.last_view = view;
            (view, inner.on_view.clone())
        };
        notify(view);
    }

    fn stopped(&self, code: WebErrorCode) {
        let notify = {
            let mut inner = self.0.borrow_mut();
            inner.last_view = EngineView {
                active: true,
                status: EngineStatus::Stopped(code),
                rich: inner.rich,
                blocks: inner.blocks,
                scroll: inner.scroll,
                fit: inner.fit,
                ..EngineView::default()
            };
            (inner.last_view, inner.on_view.clone())
        };
        (notify.1)(notify.0);
    }

    /// Start a worker for a newly opened document. `text` is the editable text of a
    /// text engine, if the shell edits it through its own input surface, and `format`
    /// is the format a checkpoint of that text is reopened as.
    pub fn open(
        &self,
        engine: WebEngine,
        source: DocSource,
        text: Option<String>,
        format: LocalFormat,
        session: [u8; 16],
    ) {
        self.close();
        let prepared = {
            let mut inner = self.0.borrow_mut();
            if inner.manifest.is_none() {
                inner.manifest = pinned_manifest().ok();
            }
            inner.manifest.as_ref().map(|manifest| {
                (
                    manifest.worker(engine).map(str::to_owned),
                    manifest
                        .packs()
                        .iter()
                        .map(|pack| pack.key)
                        .collect::<Vec<_>>(),
                    PackLoader::new(manifest),
                )
            })
        };
        let Some((path, packs, loader)) = prepared else {
            return self.stopped(WebErrorCode::BadVersion);
        };
        let Some(path) = path else {
            return self.stopped(WebErrorCode::Unsupported);
        };
        let mut supervisor = WorkerSupervisor::new(
            engine,
            path,
            packs,
            random_session(session),
            compositor::supports_bitmap(),
        );
        let rtl = matches!(
            source,
            DocSource::Blank { rtl: true } | DocSource::New { rtl: true, .. }
        );
        let actions = supervisor.start(source);
        {
            let mut inner = self.0.borrow_mut();
            if inner.loader.is_none() {
                inner.loader = Some(loader);
            }
            inner.supervisor = Some(supervisor);
            inner.shadow = text.clone();
            inner.base = text.clone();
            inner.latest = text;
            inner.format = Some(format);
            inner.rtl = rtl;
            inner.pack_source = None;
            inner.substituted = false;
            inner.held = None;
            inner.partial = false;
            inner.scroll = 0;
            inner.across = [0; 4];
            inner.fit = Fit::default();
            inner.scene_view = None;
            inner.rich = false;
            inner.supposed = engine == WebEngine::Nosos
                && matches!(format, LocalFormat::Docx | LocalFormat::Odt)
                && inner.latest.is_none();
            inner.blocks = 0;
            inner.pdf_tile_cache.clear();
            inner.pdf_cache_rev = None;
            inner.pdf_shown = false;
            inner.pdf_canvas = None;
            inner.active_slide = None;
            inner.presenter_current_slide = None;
            inner.presenter_next_slide = None;
            inner.presenter_blanked = false;
            if let Some(port) = inner.audience_port.take() {
                port.close();
            }
            if let Some((observer, _cb)) = inner.canvas_observer.take() {
                observer.disconnect();
            }
            inner.resize_scheduled = false;
        }
        place_sharp(None, false);
        self.run(actions, None);
        if engine != WebEngine::Wathaeq {
            self.observe_canvas();
            let weak = self.weak();
            request_animation_frame(move || {
                if let Some(inner) = weak.upgrade() {
                    let host = EngineHost(inner);
                    host.observe_canvas();
                    host.measure();
                }
            });
        }
    }

    pub fn set_pdf_listener(&self, listener: impl Fn(PdfHostEvent) + 'static) {
        self.0.borrow_mut().on_pdf = Some(Rc::new(listener));
    }

    pub fn set_scene_listener(&self, listener: impl Fn(SceneHostEvent) + 'static) {
        self.0.borrow_mut().on_scene = Some(Rc::new(listener));
    }

    fn emit_pdf(&self, event: PdfHostEvent) {
        let cb = self.0.borrow().on_pdf.clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }

    pub fn set_sheet_listener(&self, listener: impl Fn(SheetHostEvent) + 'static) {
        self.0.borrow_mut().on_sheet = Some(Rc::new(listener));
    }

    fn emit_sheet(&self, event: SheetHostEvent) {
        let cb = self.0.borrow().on_sheet.clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }

    fn emit_scene(&self, event: SceneHostEvent) {
        let cb = self.0.borrow().on_scene.clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }

    pub fn set_studio_listener(&self, listener: impl Fn(StudioHostEvent) + 'static) {
        self.0.borrow_mut().on_studio = Some(Rc::new(listener));
    }

    fn emit_studio(&self, event: StudioHostEvent) {
        let cb = self.0.borrow().on_studio.clone();
        if let Some(cb) = cb {
            cb(event);
        }
    }

    /// Make these changes of the side panel, all or none.
    pub fn studio_edit(&self, edits: Vec<StudioEdit>) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.edit_all(edits.into_iter().map(Command::Studio).collect())?
        };
        let rejected = actions.iter().find_map(|action| match action {
            HostAction::EditRejected(code) => Some(*code),
            _ => None,
        });
        self.run(actions, None);
        rejected.map_or(Ok(()), Err)
    }

    /// Ask something for the side panel. A recipient list comes with its bytes.
    pub fn studio_ask(&self, ask: StudioAsk, list: Option<Rc<[u8]>>) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.studio_ask(ask, list)?
        };
        self.run(actions, None);
        Ok(())
    }

    pub fn sheet_version(&self) -> Option<([u8; 16], u32, u32)> {
        let inner = self.0.borrow();
        let sup = inner.supervisor.as_ref()?;
        (sup.engine() == WebEngine::Jadawel && sup.stage() == Stage::Ready)
            .then(|| (sup.session(), sup.generation(), sup.rev()))
    }

    pub fn sheet_clipboard(&self, id: u32, source: SheetRange, cut: bool) -> bool {
        let actions = self.with_supervisor(|sup| sup.sheet_clipboard(id, source, cut));
        let sent = !actions.is_empty();
        self.run(actions, None);
        sent
    }

    /// Submit one journaled Jadawel grid edit (carrying a validated CivilDate when applicable).
    pub fn sheet_edit(&self, edit: GridEdit) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.edit(Command::Grid(edit))?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Synchronize the Jadawel viewport and retrieve the bounded accessible grid patch.
    /// Returns whether the request went out, and so will be answered.
    pub fn sheet_sync_viewport(&self, vp: GridViewport) -> bool {
        let actions = self.with_supervisor(|supervisor| supervisor.sheet_sync_viewport(vp));
        let sent = !actions.is_empty();
        self.run(actions, None);
        sent
    }

    /// Hit-test CSS viewport coordinates in the active Jadawel sheet, for click `id`.
    /// Returns whether the request went out.
    pub fn sheet_hit_test(&self, id: u32, vp: GridViewport, x_px: i32, y_px: i32) -> bool {
        let actions =
            self.with_supervisor(|supervisor| supervisor.sheet_hit_test(id, vp, x_px, y_px));
        let sent = !actions.is_empty();
        self.run(actions, None);
        sent
    }

    /// How many more sheet edits the worker can take now.
    pub fn sheet_edit_room(&self) -> usize {
        self.0
            .borrow()
            .supervisor
            .as_ref()
            .map_or(0, WorkerSupervisor::edit_room)
    }

    /// Whether sheet edits are still on their way to the worker, and whether a new one
    /// would be refused now.
    pub fn sheet_edit_state(&self) -> (bool, bool) {
        let inner = self.0.borrow();
        match inner.supervisor.as_ref() {
            Some(supervisor) => (!supervisor.is_idle(), !supervisor.accepts_edits()),
            None => (false, true),
        }
    }

    fn take_refused(&self) -> Vec<Op> {
        self.0
            .borrow_mut()
            .supervisor
            .as_mut()
            .map(WorkerSupervisor::take_refused)
            .unwrap_or_default()
    }

    /// The edit of a document the worker refused, then the ones that were not sent because
    /// of that.
    pub fn take_refused_edits(&self) -> Vec<Command> {
        let ops = self.take_refused().into_iter();
        ops.map(|op| op.command).collect()
    }

    /// The cell entries the worker refused, and the edits that were not sent because of
    /// that: entries come back to be offered again, other edits are sent again.
    pub fn take_refused_sheet_edits(&self) -> Vec<GridEdit> {
        self.take_refused()
            .into_iter()
            .filter_map(|op| match op.command {
                Command::Grid(edit) => Some(edit),
                _ => None,
            })
            .collect()
    }

    /// The slide or diagram edit the worker refused, then the ones that were not sent
    /// because of that.
    pub fn take_refused_scene_edits(&self) -> Vec<SceneOp> {
        self.take_refused()
            .into_iter()
            .filter_map(|op| match op.command {
                Command::SceneOp(op) => Some(op),
                _ => None,
            })
            .collect()
    }

    /// Request raw/display cell details for formula bar hydration.
    pub fn sheet_cell_detail(&self, at: CellRef) {
        let actions = self.with_supervisor(|supervisor| supervisor.sheet_cell_detail(at));
        self.run(actions, None);
    }

    /// Ask the worker where a jump over the whole sheet lands. Returns whether the
    /// request went out.
    pub fn sheet_navigate(&self, ask: NavRequest) -> bool {
        let NavRequest {
            kind,
            sheet,
            from_row,
            from_col,
            direction,
            nav_epoch,
            nav_seq,
        } = ask;
        let actions = self.with_supervisor(|supervisor| match kind {
            NavKind::Edge { extend } => supervisor.sheet_find_edge(
                sheet, from_row, from_col, direction, extend, nav_epoch, nav_seq,
            ),
            NavKind::Extend {
                anchor_row,
                anchor_col,
            } => supervisor.sheet_extend_selection(
                sheet,
                (anchor_row, anchor_col),
                (from_row, from_col),
                direction,
                nav_epoch,
                nav_seq,
            ),
        });
        let sent = !actions.is_empty();
        self.run(actions, None);
        sent
    }

    /// Explicitly export one Jadawel sheet as delimited CSV/TSV with formula neutralization.
    pub fn sheet_export_delimited(
        &self,
        sheet: SheetId,
        delimiter: u8,
    ) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.sheet_export_delimited(sheet, delimiter)?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Submit one typed Rosoom or Shara2e7 scene edit to the active worker.
    pub fn scene_edit(&self, op: SceneOp) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.edit(Command::SceneOp(op))?
        };
        let rejected = actions.iter().find_map(|action| match action {
            HostAction::EditRejected(code) => Some(*code),
            _ => None,
        });
        self.run(actions, None);
        match rejected {
            Some(code) => Err(code),
            None => Ok(()),
        }
    }

    /// Ask the active Rosoom or Shara2e7 worker for its latest structural summary.
    pub fn scene_inspect(&self) {
        let actions = self.with_supervisor(WorkerSupervisor::scene_inspect);
        self.run(actions, None);
    }

    /// Fetch full untruncated notes and shape text for a single Shara2e7 slide.
    pub fn scene_slide_detail(&self, slide: u64) {
        let actions = self.with_supervisor(|supervisor| supervisor.scene_slide_detail(slide));
        self.run(actions, None);
    }

    /// Tell the worker which text the caret is in.
    pub fn scene_edit_text(&self, target: Option<SceneTarget>) {
        let actions = self.with_supervisor(|supervisor| supervisor.scene_edit_text(target));
        self.run(actions, None);
    }

    /// Ask what a connector shows, now and after every edit.
    pub fn scene_line(&self, line: Option<LineAsk>) {
        let actions = self.with_supervisor(|supervisor| supervisor.scene_line(line));
        self.run(actions, None);
    }

    /// Draw the diagram as `trial` would leave it, or as it is.
    pub fn scene_try(&self, trial: Option<SceneTrial>) {
        let actions = self.with_supervisor(|supervisor| supervisor.scene_try(trial));
        self.run(actions, None);
    }

    /// Give the page a font the engine draws with, under a name of its own. The bytes
    /// are the worker's: nothing is fetched, and no other font of the device is used.
    fn add_face(&self, family: FaceFamily, bold: bool, file: &ArrayBuffer) {
        let (place, weight) = match (family, bold) {
            (FaceFamily::Carlito, false) => (0, "400"),
            (FaceFamily::Carlito, true) => (2, "700"),
            // One file with every weight between the two.
            _ => (1, "400 700"),
        };
        let known = std::mem::replace(&mut self.0.borrow_mut().faces[place], true);
        let page = web_sys::window().and_then(|window| window.document());
        let (Some(page), false) = (page, known) else {
            return;
        };
        let name = format!("Maktab {}", family.name());
        let Ok(face) = FontFace::new_with_array_buffer(&name, file) else {
            return;
        };
        face.set_weight(weight);
        let _ = page.fonts().add(&face);
        if let Ok(ready) = face.load() {
            let host = self.clone();
            spawn_local(async move {
                if JsFuture::from(ready).await.is_ok() {
                    host.emit_scene(SceneHostEvent::FontReady);
                }
            });
        }
    }

    /// Perform page/slide-space hit testing inside the active scene worker.
    pub fn scene_hit_test(&self, page_or_slide: u64, point: ScenePoint) {
        let actions =
            self.with_supervisor(|supervisor| supervisor.scene_hit_test(page_or_slide, point));
        self.run(actions, None);
    }

    pub fn sorter_previews(&self, slides: Vec<u64>) {
        let actions = self.with_supervisor(|supervisor| supervisor.sorter_previews(slides));
        self.run(actions, None);
    }

    /// Request a bounded raster render of a specific Shara2e7 slide (full or thumbnail).
    pub fn scene_render_slide(&self, slide: u64, long_edge: u32, thumbnail: bool) {
        // An edit does not end the wait for a window that is being resized: the slide keeps
        // its size until the new one is told.
        let kept = {
            let inner = self.0.borrow();
            let shown = inner.supervisor.as_ref().filter(|_| inner.room_waits);
            shown.and_then(|supervisor| supervisor.long_edge_of(slide))
        };
        let long_edge = kept.filter(|_| !thumbnail).unwrap_or(long_edge);
        let actions = self.with_supervisor(|supervisor| {
            supervisor.scene_render_slide(slide, long_edge, thumbnail)
        });
        self.run(actions, None);
    }

    /// Draw the slide on screen again if it needs another size.
    pub fn slide_long_edge(&self, long_edge: u32) {
        let actions = self.with_supervisor(|supervisor| supervisor.slide_long_edge(long_edge));
        self.run(actions, None);
    }

    /// Say that the page of a slide has another size once it has stayed the same for a moment.
    /// While a window is being resized for longer, say it about once a second.
    fn schedule_slide_room(&self) {
        let (change, told, first) = {
            let mut inner = self.0.borrow_mut();
            inner.room_changes = inner.room_changes.wrapping_add(1);
            let first = !std::mem::replace(&mut inner.room_waits, true);
            (inner.room_changes, inner.room_told, first)
        };
        self.tell_slide_room(150, told, Some(change));
        if first {
            self.tell_slide_room(1_000, told, None);
        }
    }

    /// Say it in `ms`, unless it was said since, or something came after `change`.
    fn tell_slide_room(&self, ms: u64, told: u32, change: Option<u32>) {
        let weak = self.weak();
        set_timeout(
            move || {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                {
                    let mut inner = inner.borrow_mut();
                    if inner.room_told != told || change.is_some_and(|c| c != inner.room_changes) {
                        return;
                    }
                    inner.room_told = told.wrapping_add(1);
                    inner.room_waits = false;
                }
                EngineHost(inner).emit_scene(SceneHostEvent::SlideRoom);
            },
            Duration::from_millis(ms),
        );
    }

    /// Ask for the slide once more in `ms`, unless another picture comes smaller than asked.
    fn sharpen_in(&self, ms: u32) {
        let count = {
            let mut inner = self.0.borrow_mut();
            inner.soft_slides = inner.soft_slides.wrapping_add(1);
            inner.soft_slides
        };
        let weak = self.weak();
        set_timeout(
            move || {
                if let Some(inner) = weak
                    .upgrade()
                    .filter(|inner| inner.borrow().soft_slides == count)
                {
                    let host = EngineHost(inner);
                    let engine = host.0.borrow().supervisor.as_ref().map(|sup| sup.engine());
                    if host.is_on_another_screen() || engine == Some(WebEngine::Rosoom) {
                        // Nothing says so when the canvas moved and is as large as before.
                        host.measure();
                    }
                    let actions = host.with_supervisor(WorkerSupervisor::sharpen);
                    host.run(actions, None);
                }
            },
            Duration::from_millis(u64::from(ms)),
        );
    }

    /// Track which slide IDs correspond to editor stage, presenter current, and presenter next.
    pub fn set_presenter_slides(
        &self,
        active_slide: Option<u64>,
        presenter_current: Option<u64>,
        presenter_next: Option<u64>,
        blanked: bool,
    ) {
        let mut inner = self.0.borrow_mut();
        inner.active_slide = active_slide;
        inner.presenter_current_slide = presenter_current;
        inner.presenter_next_slide = presenter_next;
        inner.presenter_blanked = blanked;
    }

    /// Attach a verified same-origin `MessagePort` for forwarding rendered slides to `/#audience`
    /// and receiving navigation-only [`AudienceNavIntent`] replies from clickers/keyboard focus.
    pub fn attach_audience_port(&self, port: MessagePort) {
        let weak = self.weak();
        let on_nav = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            let data = ev.data();
            let header_val = Reflect::get(&data, &"nav".into()).unwrap_or(JsValue::UNDEFINED);
            let Ok(buf) = header_val.dyn_into::<ArrayBuffer>() else {
                return;
            };
            if buf.byte_length() > 8 {
                return;
            }
            let bytes = Uint8Array::new(&buf).to_vec();
            if let Ok(intent) = AudienceNavIntent::decode(&bytes) {
                if let Some(inner) = weak.upgrade() {
                    EngineHost(inner).emit_scene(SceneHostEvent::AudienceNav(intent));
                }
            }
        });
        port.set_onmessage(Some(on_nav.as_ref().unchecked_ref()));
        on_nav.forget();
        port.start();
        let previous = self.0.borrow_mut().audience_port.replace(port);
        if let Some(prev) = previous {
            prev.set_onmessage(None);
            prev.close();
        }
    }

    /// Send a control event (`Blank` or `End`) over the attached audience `MessagePort`.
    pub fn send_audience_event(&self, event: AudienceEvent) {
        let port = self.0.borrow().audience_port.clone();
        if let Some(port) = port {
            let header_bytes = event.encode();
            let msg = Object::new();
            let transfer = Array::new();
            let header: JsValue = Uint8Array::from(header_bytes.as_slice()).buffer().into();
            let _ = Reflect::set(&msg, &"header".into(), &header);
            transfer.push(&header);
            let _ = port.post_message_with_transferable(&msg, &transfer);
        }
    }

    /// Close and detach any connected audience `MessagePort`.
    pub fn detach_audience_port(&self) {
        if let Some(port) = self.0.borrow_mut().audience_port.take() {
            port.close();
        }
    }

    fn forward_audience_frame(&self, frame: FrameMeta, rgba: Vec<u8>) {
        let port = self.0.borrow().audience_port.clone();
        let Some(port) = port else {
            return;
        };
        let meta = FrameMeta {
            mode: PixelMode::StraightRgba8,
            stride: frame.w.saturating_mul(4),
            ..frame
        };
        let header_bytes = AudienceEvent::Frame(meta).encode();
        let msg = Object::new();
        let transfer = Array::new();
        let header: JsValue = Uint8Array::from(header_bytes.as_slice()).buffer().into();
        let payload: JsValue = Uint8Array::from(rgba.as_slice()).buffer().into();
        let _ = Reflect::set(&msg, &"header".into(), &header);
        let _ = Reflect::set(&msg, &"payload".into(), &payload);
        transfer.push(&header);
        transfer.push(&payload);
        let _ = port.post_message_with_transferable(&msg, &transfer);
    }

    /// Submit one slot-based PDF organizer edit to the active Wathaeq worker.
    pub fn pdf_edit(&self, edit: PdfEdit) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.edit(Command::Pdf(edit))?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Send a transient password to unlock the active PDF. Never journaled.
    pub fn pdf_unlock(&self, input: UnlockInput) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.pdf_unlock(input)?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Run a bounded in-memory search in the active Wathaeq worker.
    pub fn pdf_search(&self, query: PdfSearchQuery) {
        let actions = self.with_supervisor(|supervisor| supervisor.pdf_search(query));
        self.run(actions, None);
    }

    /// Request on-demand metadata for any page index `0..page_count` (including past 512).
    pub fn pdf_page_meta(&self, index: u32) {
        let actions = self.with_supervisor(|supervisor| supervisor.pdf_page_meta(index));
        self.run(actions, None);
    }

    /// Resolve a live page slot to its current index and metadata (used past 512 pages).
    pub fn pdf_page_meta_by_slot(&self, slot: PageSlotId) {
        let actions = self.with_supervisor(|supervisor| supervisor.pdf_page_meta_by_slot(slot));
        self.run(actions, None);
    }

    /// Resize the viewport canvas (strictly viewport-bounded, never page-sized), draw
    /// any cached tiles directly from the 32 MiB LRU pixel cache, and queue only misses.
    pub fn pdf_render_tiles(&self, tiles: Vec<PdfTileRequest>, canvas_w: u32, canvas_h: u32) {
        let canvas = canvas();
        let (w, h) = (canvas_w.clamp(1, 2048), canvas_h.clamp(1, 2048));
        let waits = self.0.borrow().pdf_shown && tiles.iter().any(|tile| !tile.thumbnail);
        {
            let mut inner = self.0.borrow_mut();
            inner.pdf_canvas = waits.then_some((w, h));
            inner.pdf_drawn = false;
        }
        if let Some(canvas) = canvas.as_ref().filter(|_| !waits) {
            canvas.set_width(w);
            canvas.set_height(h);
        }
        let mut misses = Vec::new();
        let mut hits_drawn = 0u64;
        let cache_stats = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            for tile in tiles {
                let key = TileCacheKey::new(tile.key, tile.region);
                if let Some(cached) = inner.pdf_tile_cache.get_mut(&key) {
                    let target = if tile.thumbnail {
                        pdf_thumbnail(tile.key.slot, tile.region)
                    } else {
                        canvas.clone()
                    };
                    if let Some(canvas) = target.filter(|canvas| {
                        if !tile.thumbnail {
                            begin_pdf_page(canvas, &mut inner.pdf_canvas);
                            (inner.pdf_shown, inner.pdf_drawn) = (true, true);
                        }
                        compositor::draw_cached(canvas, cached, tile.canvas_x, tile.canvas_y)
                            .is_ok()
                    }) {
                        if tile.thumbnail {
                            let _ = canvas.set_attribute("data-painted", "true");
                        }
                        hits_drawn = hits_drawn.saturating_add(1);
                        continue;
                    }
                }
                misses.push(tile);
            }
            (
                inner.pdf_tile_cache.live_bytes(),
                inner.pdf_tile_cache.peak_live_bytes(),
                inner.pdf_tile_cache.hits(),
            )
        };
        if hits_drawn > 0 {
            self.emit_pdf(PdfHostEvent::TileCacheStats {
                live_bytes: cache_stats.0,
                peak_bytes: cache_stats.1,
                hits: cache_stats.2,
                tiles_drawn: hits_drawn,
            });
        }
        let actions = self.with_supervisor(|supervisor| supervisor.set_pdf_tiles(misses));
        self.run(actions, None);
    }

    /// Request export bytes from the active worker (byte-identical or incremental PDF).
    pub fn export(&self, format: LocalFormat) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.export(format)?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Export once the edits already sent are in the document.
    pub fn export_when_idle(&self, format: LocalFormat) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.export_when_idle(format)?
        };
        self.run(actions, None);
        Ok(())
    }

    /// Ask what the file would lose, once the edits already sent are in the document.
    /// The answer is [`SceneHostEvent::Losses`].
    pub fn losses_when_idle(&self, format: LocalFormat, rtl: bool) -> Result<(), WebErrorCode> {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let supervisor = inner.supervisor.as_mut().ok_or(WebErrorCode::Conflict)?;
            supervisor.losses_when_idle(format, rtl)?
        };
        self.run(actions, None);
        Ok(())
    }

    /// The user does not want the file [`SceneHostEvent::Losses`] was about.
    pub fn decline_save(&self) {
        let actions = self.with_supervisor(WorkerSupervisor::decline_save);
        self.run(actions, None);
    }

    /// A save the user asked for has not ended yet. A text document is written by itself
    /// after every edit, which is not one.
    pub fn is_saving(&self) -> bool {
        let inner = self.0.borrow();
        inner
            .supervisor
            .as_ref()
            .is_some_and(|s| s.engine() != WebEngine::Nosos && s.is_saving())
    }

    /// The formats of the slide or diagram saves that failed since this was last asked.
    pub fn take_failed_saves(&self) -> Vec<LocalFormat> {
        self.0
            .borrow_mut()
            .supervisor
            .as_mut()
            .map(WorkerSupervisor::take_failed_saves)
            .unwrap_or_default()
    }

    /// End the session. The worker, the journal and every draft are dropped.
    pub fn close(&self) {
        let actions = self.with_supervisor(WorkerSupervisor::close);
        self.run(actions, None);
        {
            let mut inner = self.0.borrow_mut();
            if let Some(running) = inner.running.take() {
                running.stop();
            }
            inner.supervisor = None;
            inner.shadow = None;
            inner.latest = None;
            inner.base = None;
            inner.format = None;
            inner.rich = false;
            inner.supposed = false;
            inner.blocks = 0;
            inner.scroll = 0;
            inner.across = [0; 4];
            inner.fit = Fit::default();
            inner.scene_view = None;
            inner.pdf_tile_cache.clear();
            inner.pdf_cache_rev = None;
            inner.pdf_shown = false;
            inner.pdf_canvas = None;
            inner.active_slide = None;
            inner.presenter_current_slide = None;
            inner.presenter_next_slide = None;
            inner.presenter_blanked = false;
            if let Some(port) = inner.audience_port.take() {
                port.close();
            }
            if let Some((observer, _cb)) = inner.canvas_observer.take() {
                observer.disconnect();
            }
            inner.resize_scheduled = false;
        }
        clear_surface();
        place_sharp(None, false);
        self.place_picture();
        self.publish();
    }

    /// The shell committed new text. The difference is sent as one edit.
    pub fn set_text(&self, text: &str) {
        {
            let mut inner = self.0.borrow_mut();
            // The latest text is tracked even while edits are not being sent, so a
            // checkpoint or a later flush starts from what the user sees.
            if inner.latest.is_none() || inner.latest.as_deref() == Some(text) {
                return;
            }
            inner.latest = Some(text.to_owned());
        }
        self.run(Vec::new(), None);
    }

    /// Restart explicitly after the worker stopped or the fonts failed to load.
    pub fn retry(&self) {
        let actions = self.with_supervisor(WorkerSupervisor::retry);
        self.run(actions, None);
    }

    /// Send the edits again that were in flight when a worker was lost.
    pub fn recover_edits(&self) {
        let actions = self.with_supervisor(WorkerSupervisor::retry_drafts);
        self.run(actions, None);
    }

    /// Drop the edits that were lost with a worker, or that the worker refused, instead
    /// of sending them again. Returns the text the worker holds, which the shell then
    /// shows, so both sides agree again. `None` if nothing was changed.
    pub fn discard_edits(&self) -> Option<String> {
        let text = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            let supervisor = inner.supervisor.as_mut()?;
            if !supervisor.is_idle() {
                // An edit is still on its way. Its acknowledgement decides the text.
                return None;
            }
            supervisor.discard_drafts();
            // A sheet or a PDF has no shell text: only the drafts go.
            let text = inner
                .base
                .as_deref()
                .and_then(|base| replay_text(base, supervisor.journal()));
            if let Some(text) = &text {
                inner.shadow = Some(text.clone());
                inner.latest = Some(text.clone());
            }
            text
        };
        self.run(Vec::new(), None);
        text
    }

    /// Reopen the session from the current shell text. The journal starts empty again
    /// and every edit the worker missed is part of the new original, so nothing is
    /// lost and the shell and the worker agree again.
    pub fn checkpoint(&self) {
        let actions = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            let (Some(latest), Some(format), Some(supervisor)) = (
                inner.latest.clone(),
                inner.format,
                inner.supervisor.as_mut(),
            ) else {
                return;
            };
            let source = if latest.is_empty() {
                DocSource::Blank { rtl: inner.rtl }
            } else {
                DocSource::Bytes {
                    format,
                    bytes: Rc::from(latest.as_bytes()),
                }
            };
            inner.base = Some(latest.clone());
            inner.shadow = Some(latest);
            inner.substituted = false;
            inner.held = None;
            inner.partial = false;
            supervisor.start(source)
        };
        clear_surface();
        self.run(actions, None);
    }

    /// Receive document events: carets, selections, acknowledgements and exports.
    pub fn set_events(&self, on_event: impl Fn(EngineEvent) + 'static) {
        self.0.borrow_mut().on_event = Some(Rc::new(on_event));
    }

    /// Send one edit of a document the engine edits in place. False if it could not
    /// be queued, in which case nothing changed.
    pub fn edit(&self, command: Command) -> bool {
        let queued = {
            let mut inner = self.0.borrow_mut();
            // A long insertion goes as several edits, cut between grapheme clusters.
            let (selected, command) = match command {
                Command::Over(selection, inside) => (Some(selection), *inside),
                other => (None, other),
            };
            let mut commands: Vec<Command> = match command {
                Command::Text(edit) => split_text_edit(edit, MAX_COMMAND_TEXT_BYTES)
                    .into_iter()
                    .map(Command::Text)
                    .collect(),
                Command::Within(cell, inside) => match *inside {
                    Command::Text(edit) => split_text_edit(edit, MAX_COMMAND_TEXT_BYTES)
                        .into_iter()
                        .map(|edit| Command::Within(cell, Box::new(Command::Text(edit))))
                        .collect(),
                    other => vec![Command::Within(cell, Box::new(other))],
                },
                other => vec![other],
            };
            // The first of them takes away what was selected.
            if let (Some(selection), Some(first)) = (selected, commands.first_mut()) {
                *first = Command::Over(selection, Box::new(first.clone()));
            }
            inner
                .supervisor
                .as_mut()
                .map(|supervisor| supervisor.edit_all(commands))
        };
        match queued {
            Some(Ok(actions)) => {
                self.run(actions, None);
                true
            }
            _ => false,
        }
    }

    /// Ask about the caret, the selection or the selected text. The answer arrives as an
    /// event with the number `ask`.
    pub fn caret(&self, request: CaretRequest, ask: u32) {
        let actions = self.with_supervisor(|supervisor| supervisor.caret(request, ask));
        self.run(actions, None);
    }

    /// Ask the engine to write the document in its own format. False while edits are
    /// on their way: the caller asks again once they are acknowledged.
    pub fn export_document(&self) -> bool {
        let requested = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            match (inner.format, inner.supervisor.as_mut()) {
                (Some(format), Some(supervisor)) => supervisor.export(format).ok(),
                _ => None,
            }
        };
        match requested {
            Some(actions) => {
                self.run(actions, None);
                true
            }
            None => false,
        }
    }

    pub fn scroll(&self) -> i32 {
        self.0.borrow().scroll
    }

    /// Show diagram page `page` at `zoom`, with page point `(x, y)` at the canvas's top
    /// left corner. Updates page and viewport together before painting so a page switch
    /// with a pan/zoom reset does not dispatch an extra render at the old coordinates.
    pub fn set_scene_view(&self, page: u32, zoom: f32, x: f32, y: f32) {
        self.0.borrow_mut().scene_view = Some((zoom, x, y));
        let actions = match self.measure_viewport() {
            Some(viewport) => {
                self.with_supervisor(|supervisor| supervisor.set_scene_view(page, viewport))
            }
            None => self.with_supervisor(|supervisor| supervisor.set_scene_page(page)),
        };
        self.run(actions, None);
    }

    /// Every scene edit of this session, for keeping unsaved work.
    pub fn scene_ops(&self) -> Vec<SceneOp> {
        self.0
            .borrow()
            .supervisor
            .as_ref()
            .map(WorkerSupervisor::scene_ops)
            .unwrap_or_default()
    }

    /// Scroll the view to this document line, in document pixels.
    pub fn scroll_to(&self, top: i32) {
        {
            let mut inner = self.0.borrow_mut();
            let top = top.clamp(0, MAX_SCROLL);
            // Before there is a page there is nothing to scroll.
            if inner.scroll == top || inner.supposed {
                return;
            }
            inner.scroll = top;
        }
        self.measure();
    }

    pub fn fit(&self) -> Fit {
        self.0.borrow().fit
    }

    /// Show the page in another place or size. `hold` while fingers are on it: the picture
    /// there is only moved and stretched then, and drawn anew once they are gone.
    pub fn set_fit(&self, fit: Fit, top: f64, hold: bool) {
        {
            let mut inner = self.0.borrow_mut();
            if !inner.fit.is_narrow() {
                return;
            }
            inner.fit = fit;
            inner.scroll = (top.round() as i32).clamp(0, MAX_SCROLL);
        }
        if hold {
            self.place_picture();
            self.publish();
        } else {
            self.measure();
        }
    }

    /// Fit the page to the view it has now.
    fn refit(&self) -> Fit {
        let width = stage().map_or(0, |stage| stage.client_width());
        let mut inner = self.0.borrow_mut();
        let across = if inner.rich && crate::nosos::by_finger() {
            inner.across
        } else {
            [0; 4]
        };
        if width > 0 {
            inner.fit = inner.fit.refit(across, f64::from(width));
        }
        inner.fit
    }

    /// Until the picture that was asked for is there, the one before it goes where it belongs
    /// in the page as it is shown now. Only for a page that is fitted.
    fn place_picture(&self) {
        let (Some(canvas), Some(stage)) = (canvas(), stage()) else {
            return;
        };
        let (fit, top, [zoom, left, from]) = {
            let inner = self.0.borrow();
            (inner.fit, f64::from(inner.scroll), inner.shown)
        };
        if !fit.is_narrow() {
            if stage.has_attribute("data-fits") {
                let _ = stage.remove_attribute("data-fits");
                let _ = canvas.style().remove_property("transform");
            }
            return;
        }
        let state = if fit.moved { "zoomed" } else { "fitted" };
        let _ = stage.set_attribute("data-fits", state);
        let _ = stage.set_attribute("data-zoom", &fit.zoom.to_string());
        let _ = stage.set_attribute("data-left", &fit.left.to_string());
        let (scale, x, y) = (
            fit.zoom / zoom,
            (left - fit.left) * fit.zoom,
            (from - top) * fit.zoom,
        );
        // Less than a pixel is the rounding of the picture.
        let there = (scale - 1.0).abs() < 0.001 && x.abs().max(y.abs()) < 0.6;
        let place = if there {
            "none".to_owned()
        } else {
            format!("translate({x:.2}px,{y:.2}px) scale({scale:.5})")
        };
        let _ = canvas.style().set_property("transform", &place);
    }

    /// Local recovery copy with the original, every acknowledged and pending edit, and
    /// any text the shell holds that was never handed to the worker.
    pub fn recovery_copy(&self) -> Option<Vec<u8>> {
        let inner = self.0.borrow();
        let supervisor = inner.supervisor.as_ref()?;
        // The shadow is the text after everything that was handed over. Once an edit
        // was refused there is no shadow, and the same text is rebuilt from the
        // journal and the drafts.
        let handed = inner.shadow.clone().or_else(|| {
            let acknowledged = replay_text(inner.base.as_deref()?, supervisor.journal())?;
            apply_text_ops(acknowledged, supervisor.drafts())
        });
        let unsent = match (handed, inner.latest.as_deref()) {
            (Some(handed), Some(latest)) => diff_edit(&handed, latest, 0),
            _ => None,
        };
        supervisor.recovery_copy_with(unsent)
    }

    /// Size the backing store to the laid out canvas and compute the matching viewport.
    /// Wathaeq manages its own bounded viewport canvas and tile grid, so it returns `None`.
    fn measure_viewport(&self) -> Option<Viewport> {
        let canvas = canvas()?;
        let engine = self.0.borrow().supervisor.as_ref().map(|sup| sup.engine());
        if engine.is_none_or(|e| e == WebEngine::Wathaeq) {
            return None;
        }
        // A phone fits the page first. Asked for before, it would be drawn twice.
        if self.0.borrow().supposed && crate::nosos::by_finger() {
            return None;
        }
        let fit = self.refit();
        // Before anything is measured: a fitted page has another canvas.
        self.place_picture();
        let raw_ratio = web_sys::window().map_or(1.0, |window| window.device_pixel_ratio());
        self.0.borrow_mut().screen_ratio = Some(raw_ratio);
        if engine == Some(WebEngine::Rosoom) {
            align_stage(raw_ratio);
        }
        let (w, h, ratio) = if engine == Some(WebEngine::Jadawel) {
            crate::jadawel::jadawel_surface_geometry(
                canvas.client_width().max(0) as u32,
                canvas.client_height().max(0) as u32,
                raw_ratio,
                u64::from(compositor::MAX_SURFACE_PX),
            )
        } else {
            let css = |px: i32| px.max(0) as u32;
            let size = (css(canvas.client_width()), css(canvas.client_height()));
            let mut surface = compositor::surface_size(size, raw_ratio);
            if fit.is_narrow() {
                let most = most_scale(self.0.borrow().across) / fit.zoom;
                surface = compositor::at_most(size, surface, most);
            }
            let (mut w, mut h, ratio) = surface;
            if w == 0 || h == 0 {
                (w, h) = FALLBACK_SURFACE;
            }
            (w, h, ratio)
        };
        // A slide is as large as its picture, and only that sets its canvas.
        if engine != Some(WebEngine::Shara2e7) {
            let from_right = engine == Some(WebEngine::Jadawel)
                && web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.get_element_by_id("jadawelWorkspace"))
                    .and_then(|sheet| sheet.get_attribute("data-sheet-rtl"))
                    .is_some_and(|rtl| rtl == "true");
            let before = self.0.borrow_mut().canvas_ratio.replace(ratio);
            let scale = before.map_or(1.0, |before| ratio / before);
            compositor::resize_keeping(&canvas, w, h, scale, from_right);
        }
        let (scroll, scene) = {
            let inner = self.0.borrow();
            (f64::from(inner.scroll), inner.scene_view)
        };
        // A diagram is drawn at its zoom, from the page point at the top left corner.
        // A document is drawn at its zoom too, from the line that was scrolled to. The scale
        // is told in small steps, and far down in a long one the rest of a step is seen.
        let unit = f64::from(Viewport::UNIT_SCALE) * ratio;
        let step = (fit.zoom * unit).round() / unit;
        let page = (step, fit.left * step, scroll * step);
        self.0.borrow_mut().asked = [fit.zoom, fit.left, scroll];
        let (zoom, x, y) = scene.map_or(page, |(zoom, x, y)| {
            let zoom = f64::from(zoom);
            (zoom, f64::from(x) * zoom, f64::from(y) * zoom)
        });
        let view = |(w, h, ratio): (u32, u32, f64), x: f64, y: f64| Viewport {
            x: x.round() as i32,
            y: y.round() as i32,
            w,
            h,
            scale: (ratio * zoom * f64::from(Viewport::UNIT_SCALE)).round() as u32,
            font_epoch: 0,
        };
        let usual = view((w, h, ratio), x * ratio, y * ratio);
        if engine == Some(WebEngine::Rosoom) {
            let room = canvas.get_bounding_client_rect();
            let most = self.0.borrow().most_sharp;
            let size = compositor::sharp_size(
                [room.left(), room.top(), room.width(), room.height()],
                raw_ratio,
                ratio,
                most,
            );
            place_sharp(size, self.usual_is_old());
            // From where the usual one starts, which is rounded to its larger pixels. Nothing
            // moves when it gets sharp.
            let sharp = size.map(|size| {
                let from = |px: i32, inset: f64| f64::from(px) / ratio * size.ratio + inset;
                view(
                    (size.w, size.h, size.ratio),
                    from(usual.x, size.inset.0),
                    from(usual.y, size.inset.1),
                )
            });
            let actions = self.with_supervisor(|supervisor| supervisor.set_sharp(sharp));
            self.run(actions, None);
        }
        Some(usual)
    }

    /// Whether only the sharp picture shows the last changes.
    fn usual_is_old(&self) -> bool {
        let inner = self.0.borrow();
        inner
            .supervisor
            .as_ref()
            .is_some_and(WorkerSupervisor::usual_is_old)
    }

    /// Give back the memory of the sharp picture until there is another one.
    #[must_use]
    fn drop_sharp(&self, failed: bool) -> Vec<HostAction> {
        if let Some(sharp) = canvas_by_id(SHARP_ID) {
            give_back(&sharp, self.usual_is_old());
        }
        self.with_supervisor(|supervisor| supervisor.drop_sharp(failed))
    }

    /// Draw a part of the sharp picture, and show it once it has all of them.
    /// What is to be done after it comes after what waits already.
    fn draw_sharp(
        &self,
        frame: &FrameMeta,
        payload: &JsValue,
        at: (i32, i32),
        last: bool,
    ) -> Vec<HostAction> {
        let of = {
            let inner = self.0.borrow();
            inner.supervisor.as_ref().and_then(WorkerSupervisor::sharp)
        };
        let (Some(sharp), Some(of)) = (canvas_by_id(SHARP_ID), of) else {
            compositor::dispose(payload);
            return Vec::new();
        };
        // The one before may still be there, and nobody sees two of them mixed.
        sharp.set_hidden(true);
        let size = (of.w, of.h);
        match compositor::draw_sharp(&sharp, size, frame, payload, at.0, at.1) {
            Ok(()) => {
                sharp.set_hidden(!last);
                return Vec::new();
            }
            // The picture there is stays, or a smaller one takes its place.
            Err(WebErrorCode::Limit) => fit_canvas(&sharp, 0, 0),
            // Once says nothing about the next one.
            Err(_) => return self.drop_sharp(true),
        }
        let actions = self.with_supervisor(|supervisor| supervisor.set_sharp(None));
        {
            let mut inner = self.0.borrow_mut();
            inner.most_sharp = if inner.most_sharp > compositor::SMALL_SHARP_PX {
                compositor::SMALL_SHARP_PX
            } else {
                0
            };
        }
        self.schedule_measure();
        actions
    }

    /// Attach a `ResizeObserver` to the engine canvas so container or window resizes
    /// synchronize the backing store and sheet CSS viewport geometry.
    fn observe_canvas(&self) {
        if self.0.borrow().canvas_observer.is_some() {
            return;
        }
        let Some(el) = canvas() else {
            return;
        };
        let weak = self.weak();
        let cb = Closure::<dyn FnMut(Array)>::new(move |_entries: Array| {
            if let Some(inner) = weak.upgrade() {
                EngineHost(inner).schedule_measure();
            }
        });
        if let Ok(observer) = ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            observer.observe(&el);
            // A diagram's canvas can move in it without another size.
            if let Some(panel) = stage().and_then(|stage| stage.parent_element()) {
                observer.observe(&panel);
            }
            self.0.borrow_mut().canvas_observer = Some((observer, cb));
        }
    }

    /// What is beside the canvas changed. A diagram is measured again: its canvas may be at
    /// another place and as large as before, and no observer tells that.
    pub fn may_have_moved(&self) {
        let engine = self.0.borrow().supervisor.as_ref().map(|sup| sup.engine());
        if engine == Some(WebEngine::Rosoom) {
            self.schedule_measure();
        }
    }

    /// Coalesce canvas resize observations to one measurement per animation frame.
    fn schedule_measure(&self) {
        {
            let mut inner = self.0.borrow_mut();
            if inner.resize_scheduled {
                return;
            }
            inner.resize_scheduled = true;
        }
        let weak = self.weak();
        request_animation_frame(move || {
            if let Some(inner) = weak.upgrade() {
                inner.borrow_mut().resize_scheduled = false;
                EngineHost(inner).measure();
            }
        });
    }

    /// Size the backing store to the laid out canvas and request that viewport.
    /// Wathaeq manages its own bounded viewport canvas and tile grid, so `measure()` skips it.
    fn measure(&self) {
        let Some(viewport) = self.measure_viewport() else {
            return;
        };
        let engine = self.0.borrow().supervisor.as_ref().map(|sup| sup.engine());
        if engine == Some(WebEngine::Shara2e7) {
            self.schedule_slide_room();
        }
        if engine == Some(WebEngine::Jadawel) {
            // Sync Jadawel's CSS viewport geometry before requesting Paint so the worker
            // updates `active_viewport` and hit-testing geometry alongside the backing store.
            let (width_px, height_px) = canvas()
                .map(|c| {
                    let rect = c.get_bounding_client_rect();
                    (rect.width().round() as u32, rect.height().round() as u32)
                })
                .unwrap_or((0, 0));
            if width_px >= 64 && height_px >= 64 {
                self.emit_sheet(SheetHostEvent::CanvasResized {
                    width_px,
                    height_px,
                });
            }
        }
        let actions = self.with_supervisor(|supervisor| supervisor.set_viewport(viewport));
        self.run(actions, None);
    }

    /// Send the difference between what the worker has and the latest shell text.
    fn flush_text(&self) -> Vec<HostAction> {
        let mut inner = self.0.borrow_mut();
        let inner = &mut *inner;
        let (Some(shadow), Some(latest), Some(supervisor)) = (
            inner.shadow.as_ref(),
            inner.latest.as_ref(),
            inner.supervisor.as_mut(),
        ) else {
            return Vec::new();
        };
        // Whole clusters only: a vowel mark is sent with its letter.
        let Some(edit) = diff_edit(shadow, latest, 0) else {
            return Vec::new();
        };
        // A large paste is queued as several bounded edits, all or none. A refusal
        // to queue leaves the shadow alone, so the next flush sends the whole
        // difference again once the worker can take edits, and the view reports the
        // gap until then. Queued is not applied: if the worker later refuses a middle
        // part, the earlier parts stay applied, the rest are dropped and the shadow
        // is cleared. A checkpoint recovers from that.
        let commands = split_text_edit(edit, MAX_COMMAND_TEXT_BYTES)
            .into_iter()
            .map(Command::Text)
            .collect();
        match supervisor.edit_all(commands) {
            Ok(actions) => {
                inner.shadow = Some(latest.clone());
                actions
            }
            Err(_) => Vec::new(),
        }
    }

    /// Perform supervisor actions. `payload` is the transferable of the message that
    /// produced them, if any. It is drawn or closed exactly once.
    fn run(&self, actions: Vec<HostAction>, payload: Option<&JsValue>) {
        let mut queue: std::collections::VecDeque<HostAction> = actions.into();
        let mut consumed = payload.is_none();
        let mut events = Vec::new();
        let mut table_created = false;
        loop {
            let Some(action) = queue.pop_front() else {
                let more = self.flush_text();
                if more.is_empty() {
                    break;
                }
                queue.extend(more);
                continue;
            };
            // Whoever hears of these may send an edit at once. The worker takes requests
            // only in the order of their numbers, so the ones already made go first.
            let is_news = matches!(
                action,
                HostAction::EditRejected(_)
                    | HostAction::EditUnchanged { .. }
                    | HostAction::SceneDiagram(_)
                    | HostAction::SceneDeck(_)
                    | HostAction::SceneSlideDetail { .. }
                    | HostAction::SceneLine { .. }
                    // The answer to it is a save.
                    | HostAction::SceneLosses { .. }
                    | HostAction::Studio { .. }
                    | HostAction::StudioFailed { .. }
                    | HostAction::StudioRefused(_)
                    | HostAction::StudioUnchanged
            );
            if is_news
                && queue
                    .iter()
                    .any(|next| matches!(next, HostAction::Post { .. }))
            {
                queue.push_back(action);
                continue;
            }
            match action {
                HostAction::Spawn { generation, path } => {
                    if !self.spawn(generation, &path) {
                        queue.extend(self.with_supervisor(|supervisor| {
                            supervisor.fault(generation, Fault::Bootstrap)
                        }));
                    }
                }
                HostAction::Terminate { generation } => {
                    let running = {
                        let mut inner = self.0.borrow_mut();
                        if inner.running.as_ref().map(|run| run.generation) == Some(generation) {
                            inner.running.take()
                        } else {
                            None
                        }
                    };
                    if let Some(running) = running {
                        running.stop();
                    }
                }
                HostAction::Post {
                    generation,
                    mut header,
                    attachment,
                } => {
                    let posted = self.post(generation, &header, attachment.as_deref());
                    header.zeroize();
                    if !posted {
                        queue.extend(self.with_supervisor(|supervisor| {
                            supervisor.fault(generation, Fault::Transfer)
                        }));
                    }
                }
                HostAction::Watch {
                    generation,
                    request,
                    ms,
                } => {
                    let Some(session) = self
                        .0
                        .borrow()
                        .supervisor
                        .as_ref()
                        .map(WorkerSupervisor::session)
                    else {
                        continue;
                    };
                    let weak = self.weak();
                    set_timeout(
                        move || {
                            if let Some(inner) = weak.upgrade() {
                                let host = EngineHost(inner);
                                let actions = host.with_supervisor(|supervisor| {
                                    supervisor.timed_out(session, generation, request)
                                });
                                host.run(actions, None);
                            }
                        },
                        Duration::from_millis(u64::from(ms)),
                    );
                }
                HostAction::LoadPack(id) => {
                    let steps = self
                        .0
                        .borrow_mut()
                        .loader
                        .as_mut()
                        .map(|loader| loader.request(id))
                        .unwrap_or_default();
                    self.load(steps);
                }
                HostAction::Draw { frame, dx, dy } => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        match canvas() {
                            Some(canvas) => {
                                // The canvas may have the size of another picture, and
                                // this one would be drawn into a part of it.
                                let view = {
                                    let inner = self.0.borrow();
                                    inner.supervisor.as_ref().and_then(|s| s.viewport())
                                };
                                if let Some(view) = view {
                                    fit_canvas(&canvas, view.w, view.h);
                                }
                                // A frame whose pixels do not match its own header
                                // came from a broken worker.
                                let drawn = compositor::draw(&canvas, &frame, payload, dx, dy);
                                hide_sharp();
                                // What is on screen is this frame, or after a failed
                                // draw not a frame that could be called partial.
                                {
                                    let mut inner = self.0.borrow_mut();
                                    inner.partial = drawn.is_ok() && frame.partial;
                                    // Only a picture of what was asked for last is drawn.
                                    inner.shown = inner.asked;
                                }
                                self.place_picture();
                                if drawn == Err(WebErrorCode::BadFrame) {
                                    queue.extend(self.with_supervisor(|supervisor| {
                                        supervisor.fault(supervisor.generation(), Fault::Transfer)
                                    }));
                                }
                            }
                            None => {
                                // Nothing is shown, so nothing shown is partial.
                                self.0.borrow_mut().partial = false;
                                compositor::dispose(payload);
                            }
                        }
                    }
                }
                HostAction::DrawSharp {
                    frame,
                    dx,
                    dy,
                    last,
                } => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        queue.extend(self.draw_sharp(&frame, payload, (dx, dy), last));
                    }
                }
                HostAction::PatchSharp { frame, areas } => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        let patched = canvas_by_id(SHARP_ID)
                            .map(|sharp| compositor::patch_sharp(&sharp, &frame, &areas, payload));
                        if patched != Some(Ok(())) {
                            compositor::dispose(payload);
                            queue.extend(self.drop_sharp(true));
                        }
                    }
                }
                HostAction::DrawPdfTile {
                    frame,
                    dx,
                    dy,
                    key,
                    region,
                } => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        let target =
                            if key.options & maktab_protocol::web::pdf::TILE_OPT_THUMBNAIL != 0 {
                                pdf_thumbnail(key.slot, region)
                            } else {
                                canvas()
                            };
                        match target {
                            Some(canvas) => {
                                if key.options & maktab_protocol::web::pdf::TILE_OPT_THUMBNAIL == 0
                                {
                                    let mut inner = self.0.borrow_mut();
                                    begin_pdf_page(&canvas, &mut inner.pdf_canvas);
                                    (inner.pdf_shown, inner.pdf_drawn) = (true, true);
                                }
                                match compositor::draw_and_retain(&canvas, &frame, payload, dx, dy)
                                {
                                    Ok(cached) => {
                                        if key.options
                                            & maktab_protocol::web::pdf::TILE_OPT_THUMBNAIL
                                            != 0
                                        {
                                            let _ = canvas.set_attribute("data-painted", "true");
                                        }
                                        let bytes = (frame.stride as usize)
                                            .saturating_mul(frame.h as usize);
                                        let (live_bytes, peak_bytes, hits) = {
                                            let mut inner = self.0.borrow_mut();
                                            inner.partial = frame.partial;
                                            let _ = inner.pdf_tile_cache.admit_value(
                                                TileCacheKey::new(key, region),
                                                bytes,
                                                cached,
                                            );
                                            (
                                                inner.pdf_tile_cache.live_bytes(),
                                                inner.pdf_tile_cache.peak_live_bytes(),
                                                inner.pdf_tile_cache.hits(),
                                            )
                                        };
                                        self.emit_pdf(PdfHostEvent::TileCacheStats {
                                            live_bytes,
                                            peak_bytes,
                                            hits,
                                            tiles_drawn: 1,
                                        });
                                    }
                                    Err(WebErrorCode::BadFrame) => {
                                        queue.extend(self.with_supervisor(|supervisor| {
                                            supervisor
                                                .fault(supervisor.generation(), Fault::Transfer)
                                        }));
                                    }
                                    Err(_) => {}
                                }
                            }
                            None => compositor::dispose(payload),
                        }
                    }
                }
                HostAction::Discard => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        compositor::dispose(payload);
                    }
                }
                HostAction::Patch(patch) => {
                    if patch.status == PatchStatus::Substituted {
                        self.0.borrow_mut().substituted = true;
                    }
                    if matches!(patch.status, PatchStatus::Signed | PatchStatus::Restricted) {
                        self.0.borrow_mut().held = Some(patch.status);
                    }
                    let whole = patch.status == PatchStatus::Complete
                        && patch.focus.is_none()
                        && self
                            .0
                            .borrow()
                            .supervisor
                            .as_ref()
                            .is_some_and(|supervisor| supervisor.engine() == WebEngine::Nosos);
                    project(&patch, whole);
                    self.emit_pdf(PdfHostEvent::Patch(patch));
                }
                HostAction::EditUnchanged { rev } => {
                    self.emit_scene(SceneHostEvent::EditUnchanged { rev });
                }
                HostAction::EditRejected(code) => {
                    // The worker no longer matches the shell text. Stop sending edits
                    // instead of building on a state the user is not looking at.
                    self.0.borrow_mut().shadow = None;
                    let engine = self
                        .0
                        .borrow()
                        .supervisor
                        .as_ref()
                        .map(WorkerSupervisor::engine);
                    // A sheet, a diagram and a deck say why themselves, more exactly than
                    // the general message, which would take the place of theirs.
                    if !matches!(
                        engine,
                        Some(WebEngine::Jadawel | WebEngine::Rosoom | WebEngine::Shara2e7)
                    ) {
                        events.push(EngineEvent::Rejected(code));
                    }
                    match engine {
                        Some(WebEngine::Wathaeq) => self.emit_pdf(PdfHostEvent::EditRejected(code)),
                        Some(WebEngine::Jadawel) => {
                            self.emit_sheet(SheetHostEvent::EditRejected(code))
                        }
                        Some(WebEngine::Rosoom | WebEngine::Shara2e7) => {
                            self.emit_scene(SceneHostEvent::EditRejected(code))
                        }
                        _ => {}
                    }
                }
                HostAction::Exported { format, .. } => {
                    // The exported file is copied out of the transferred buffer. It
                    // goes to the session and from there only to a local save.
                    let bytes = payload
                        .filter(|_| !consumed)
                        .and_then(|payload| payload.dyn_ref::<ArrayBuffer>())
                        .map(|buffer| Uint8Array::new(buffer).to_vec());
                    consumed = true;
                    // One copy, to the viewer that asked for it.
                    let engine = self
                        .0
                        .borrow()
                        .supervisor
                        .as_ref()
                        .map(WorkerSupervisor::engine);
                    match (engine, bytes) {
                        (Some(WebEngine::Wathaeq), Some(bytes)) => {
                            self.emit_pdf(PdfHostEvent::Exported { format, bytes });
                        }
                        (Some(WebEngine::Wathaeq), None) => {
                            self.emit_pdf(PdfHostEvent::ExportFailed(WebErrorCode::BadFrame));
                        }
                        (Some(WebEngine::Jadawel), Some(bytes)) => {
                            self.emit_sheet(SheetHostEvent::Exported { format, bytes });
                        }
                        (Some(WebEngine::Jadawel), None) => {
                            self.emit_sheet(SheetHostEvent::ExportFailed(WebErrorCode::BadFrame));
                        }
                        (Some(WebEngine::Rosoom | WebEngine::Shara2e7), Some(bytes)) => {
                            self.emit_scene(SceneHostEvent::Exported { format, bytes });
                        }
                        (Some(WebEngine::Rosoom | WebEngine::Shara2e7), None) => {
                            self.emit_scene(SceneHostEvent::ExportFailed(WebErrorCode::BadFrame));
                        }
                        (_, Some(bytes)) => events.push(EngineEvent::Exported(bytes)),
                        (_, None) => {
                            events.push(EngineEvent::ExportFailed(WebErrorCode::BadFrame));
                        }
                    }
                }
                HostAction::ExportFailed(code) => {
                    consumed = true;
                    let engine = self
                        .0
                        .borrow()
                        .supervisor
                        .as_ref()
                        .map(WorkerSupervisor::engine);
                    events.push(EngineEvent::ExportFailed(code));
                    match engine {
                        Some(WebEngine::Wathaeq) => self.emit_pdf(PdfHostEvent::ExportFailed(code)),
                        Some(WebEngine::Jadawel) => {
                            self.emit_sheet(SheetHostEvent::ExportFailed(code))
                        }
                        Some(WebEngine::Rosoom | WebEngine::Shara2e7) => {
                            self.emit_scene(SceneHostEvent::ExportFailed(code))
                        }
                        _ => {}
                    }
                }
                HostAction::PdfDocument(summary) => {
                    {
                        let mut inner = self.0.borrow_mut();
                        if inner.pdf_cache_rev != Some(summary.rev) {
                            inner.pdf_tile_cache.clear();
                            inner.pdf_cache_rev = Some(summary.rev);
                        }
                    }
                    self.emit_pdf(PdfHostEvent::Document(summary));
                }
                HostAction::PdfInspectFailed(code) => {
                    self.emit_pdf(PdfHostEvent::InspectFailed(code));
                }
                HostAction::PdfPageMeta { index, page } => {
                    self.emit_pdf(PdfHostEvent::PageMeta { index, page });
                }
                HostAction::PdfPageMetaFailed(code) => {
                    self.emit_pdf(PdfHostEvent::PageMetaFailed(code));
                }
                HostAction::PdfSearch(results) => {
                    self.emit_pdf(PdfHostEvent::Search(results));
                }
                HostAction::PdfUnlockFailed(code) => {
                    self.emit_pdf(PdfHostEvent::UnlockFailed(code));
                }
                HostAction::PdfPageFailed => {
                    // Parts drawn now or kept from before may be on the canvas.
                    let partly = {
                        let mut inner = self.0.borrow_mut();
                        if !inner.pdf_drawn {
                            if let Some(canvas) = canvas() {
                                begin_pdf_page(&canvas, &mut inner.pdf_canvas);
                            }
                            inner.pdf_shown = false;
                        }
                        inner.pdf_drawn
                    };
                    self.emit_pdf(PdfHostEvent::PageFailed { partly });
                }
                HostAction::PdfTileDiscarded => {
                    self.emit_pdf(PdfHostEvent::TileDiscarded);
                }
                HostAction::SceneDiagram(summary) => {
                    self.emit_scene(SceneHostEvent::Diagram(summary));
                }
                HostAction::SceneDeck(summary) => {
                    self.emit_scene(SceneHostEvent::Deck(summary));
                }
                HostAction::SceneSlideDetail { rev, detail } => {
                    self.emit_scene(SceneHostEvent::SlideDetail { rev, detail });
                }
                HostAction::SceneSlideDetailFailed { slide, code } => {
                    self.emit_scene(SceneHostEvent::SlideDetailFailed { slide, code });
                }
                HostAction::SceneInspectFailed(code) => {
                    self.emit_scene(SceneHostEvent::InspectFailed(code));
                }
                HostAction::SceneHit(target) => {
                    self.emit_scene(SceneHostEvent::Hit(target));
                }
                HostAction::SceneTextStyle(style) => {
                    self.emit_scene(SceneHostEvent::TextStyle(style));
                }
                HostAction::SceneLine { rev, view, is_last } => {
                    self.emit_scene(SceneHostEvent::Line { rev, view, is_last });
                }
                HostAction::SceneLosses { format, losses } => {
                    self.emit_scene(SceneHostEvent::Losses { format, losses });
                }
                HostAction::SceneTextDrawn => self.emit_scene(SceneHostEvent::TextDrawn),
                HostAction::SceneTextNotDrawn => self.emit_scene(SceneHostEvent::TextNotDrawn),
                HostAction::Sharpen { ms } => self.sharpen_in(ms),
                action @ (HostAction::SceneFace(family) | HostAction::SceneBoldFace(family)) => {
                    let bold = matches!(action, HostAction::SceneBoldFace(_));
                    if let Some(file) = payload
                        .filter(|_| !consumed)
                        .and_then(|payload| payload.dyn_ref::<ArrayBuffer>())
                    {
                        self.add_face(family, bold, file);
                    }
                    consumed = true;
                }
                HostAction::DrawSlideFrame {
                    slide,
                    thumbnail,
                    frame,
                } => {
                    if let Some(payload) = payload.filter(|_| !consumed) {
                        consumed = true;
                        let mut next: Option<HtmlCanvasElement> = None;
                        let (targets, want_audience) = {
                            let inner = self.0.borrow();
                            let mut canvases = Vec::new();
                            if thumbnail {
                                if let Some(c) = canvas_by_id(&format!("slide-thumb-{slide}")) {
                                    canvases.push(c);
                                }
                                if inner.presenter_next_slide == Some(slide) {
                                    if let Some(c) = canvas_by_id("presenterNextCanvas") {
                                        // A small picture for the list of slides does
                                        // not take the place of the one made for here.
                                        let id = Some(slide.to_string());
                                        let same = c.get_attribute("data-slide") == id;
                                        if !same || frame.w >= c.width() {
                                            next = Some(c.clone());
                                            canvases.push(c);
                                        }
                                    }
                                }
                                (canvases, false)
                            } else {
                                if inner.active_slide == Some(slide) {
                                    if let Some(c) = canvas() {
                                        canvases.push(c);
                                    }
                                }
                                let is_current = inner.presenter_current_slide == Some(slide);
                                if is_current {
                                    if let Some(c) = canvas_by_id("presenterCurrentCanvas") {
                                        canvases.push(c);
                                    }
                                    if !inner.presenter_blanked {
                                        if let Some(c) = canvas_by_id("inlineAudienceCanvas") {
                                            canvases.push(c);
                                        }
                                    }
                                }
                                let forward = is_current
                                    && !inner.presenter_blanked
                                    && inner.audience_port.is_some();
                                (canvases, forward)
                            }
                        };
                        match compositor::draw_to_canvases(&targets, &frame, payload, want_audience)
                        {
                            Ok(rgba) => {
                                self.0.borrow_mut().partial = frame.partial;
                                if let Some(canvas) = next {
                                    let _ = canvas.set_attribute("data-slide", &slide.to_string());
                                    crate::scene_views::mark_next_slide(Some(slide));
                                }
                                if let Some(bytes) = rgba {
                                    self.forward_audience_frame(frame, bytes);
                                }
                                self.emit_scene(SceneHostEvent::SlideFrame {
                                    slide,
                                    thumbnail,
                                    w: frame.w,
                                    h: frame.h,
                                });
                            }
                            Err(WebErrorCode::BadFrame) => {
                                queue.extend(self.with_supervisor(|supervisor| {
                                    supervisor.fault(supervisor.generation(), Fault::Transfer)
                                }));
                            }
                            Err(_) => {}
                        }
                    }
                }
                HostAction::Status(status) => {
                    // Invalidate before publishing the empty edit queue. Otherwise a
                    // queued Undo can survive a discarded move and undo an older edit.
                    if status.invalidates_sheet() {
                        self.emit_sheet(SheetHostEvent::WorkerRestarted);
                    }
                    if status == EngineStatus::Recovering {
                        {
                            let mut inner = self.0.borrow_mut();
                            inner.pdf_tile_cache.clear();
                            inner.pdf_cache_rev = None;
                        }
                        self.send_audience_event(AudienceEvent::Blank);
                        self.emit_pdf(PdfHostEvent::WorkerRestarted);
                        let held = self
                            .0
                            .borrow()
                            .supervisor
                            .as_ref()
                            .is_some_and(|supervisor| !supervisor.drafts().is_empty());
                        self.emit_scene(SceneHostEvent::WorkerRestarted { held });
                    }
                }
                HostAction::SheetWorkbook(summary) => {
                    self.emit_sheet(SheetHostEvent::Workbook(summary));
                }
                HostAction::SheetGrid(patch) => {
                    self.emit_sheet(SheetHostEvent::Grid(patch));
                }
                HostAction::SheetTableCreated => table_created = true,
                HostAction::SheetHit { id, hit } => {
                    self.emit_sheet(SheetHostEvent::Hit { id, hit });
                }
                HostAction::SheetClipboard(id, text) => {
                    self.emit_sheet(SheetHostEvent::Clipboard(id, text));
                }
                HostAction::SheetCell(detail) => {
                    self.emit_sheet(SheetHostEvent::Cell(detail));
                }
                HostAction::SheetEdge(edge) => {
                    self.emit_sheet(SheetHostEvent::Edge(edge));
                }
                HostAction::SheetNavFailed {
                    jump,
                    nav_epoch,
                    nav_seq,
                } => {
                    self.emit_sheet(SheetHostEvent::NavFailed {
                        jump,
                        nav_epoch,
                        nav_seq,
                    });
                }
                HostAction::Studio { topic, rev, view } => {
                    self.emit_studio(StudioHostEvent::View { topic, rev, view });
                }
                HostAction::StudioFailed { topic, code } => {
                    self.emit_studio(StudioHostEvent::Failed { topic, code });
                }
                HostAction::StudioRefused(code) => {
                    self.emit_studio(StudioHostEvent::Refused(code));
                }
                HostAction::StudioUnchanged => self.emit_studio(StudioHostEvent::Unchanged),
                HostAction::StudioLetters { .. } => {
                    let bytes = payload
                        .filter(|_| !consumed)
                        .and_then(|payload| payload.dyn_ref::<ArrayBuffer>())
                        .map(|buffer| Uint8Array::new(buffer).to_vec());
                    consumed = true;
                    self.emit_studio(match bytes {
                        Some(bytes) => StudioHostEvent::Letters(bytes),
                        None => StudioHostEvent::Failed {
                            topic: StudioTopic::Letters,
                            code: WebErrorCode::BadFrame,
                        },
                    });
                }
                HostAction::SheetConflict => {
                    self.emit_sheet(SheetHostEvent::Conflict);
                }
                HostAction::View { ask, view } => events.push(EngineEvent::View(ask, view)),
                HostAction::ViewFailed { ask, code } => {
                    events.push(EngineEvent::ViewFailed(ask, code));
                }
                HostAction::Copied { ask } => {
                    consumed = true;
                    let text = payload
                        .and_then(|payload| payload.dyn_ref::<ArrayBuffer>())
                        .and_then(|text| String::from_utf8(Uint8Array::new(text).to_vec()).ok());
                    events.push(EngineEvent::Copied(ask, text.unwrap_or_default()));
                }
            }
        }
        if let Some(payload) = payload.filter(|_| !consumed) {
            compositor::dispose(payload);
        }
        if std::mem::take(&mut self.0.borrow_mut().acked) {
            let idle = self
                .0
                .borrow()
                .supervisor
                .as_ref()
                .is_some_and(WorkerSupervisor::is_idle);
            events.push(EngineEvent::Advanced {
                idle,
                table_created,
            });
        }
        self.publish();
        // Handlers run with no borrow held, so they may call back into the host.
        let on_event = self.0.borrow().on_event.clone();
        if let Some(on_event) = on_event {
            for event in events {
                on_event(event);
            }
        }
    }

    fn spawn(&self, generation: u32, path: &str) -> bool {
        let options = WorkerOptions::new();
        options.set_type(WorkerType::Module);
        let Ok(worker) = Worker::new_with_options(path, &options) else {
            return false;
        };
        let weak = self.weak();
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            if let Some(inner) = weak.upgrade() {
                EngineHost(inner).on_message(generation, &event.data());
            }
        });
        let fault = |kind: Fault| {
            let weak = self.weak();
            move || {
                if let Some(inner) = weak.upgrade() {
                    let host = EngineHost(inner);
                    let actions =
                        host.with_supervisor(|supervisor| supervisor.fault(generation, kind));
                    host.run(actions, None);
                }
            }
        };
        let on_error = fault(Fault::WorkerError);
        let error = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            // The event carries a message and a location. Neither is read or logged.
            event.prevent_default();
            on_error();
        });
        let on_message_error = fault(Fault::MessageError);
        let message_error =
            Closure::<dyn FnMut(MessageEvent)>::new(move |_: MessageEvent| on_message_error());
        worker.set_onmessage(Some(message.as_ref().unchecked_ref()));
        worker.set_onerror(Some(error.as_ref().unchecked_ref()));
        worker.set_onmessageerror(Some(message_error.as_ref().unchecked_ref()));
        let previous = self.0.borrow_mut().running.replace(Running {
            generation,
            worker,
            _message: message,
            _error: error,
            _message_error: message_error,
        });
        if let Some(previous) = previous {
            previous.stop();
        }
        true
    }

    fn post(&self, generation: u32, header: &[u8], attachment: Option<&[u8]>) -> bool {
        let inner = self.0.borrow();
        let Some(running) = inner
            .running
            .as_ref()
            .filter(|run| run.generation == generation)
        else {
            // The generation is already gone. Its supervisor state was invalidated.
            return true;
        };
        let message = Object::new();
        let transfer = Array::new();
        // Fresh JS-owned copies: nothing transferred aliases WASM memory, and the
        // retained original stays available for a restart.
        let header: JsValue = Uint8Array::from(header).buffer().into();
        let _ = Reflect::set(&message, &"header".into(), &header);
        transfer.push(&header);
        if let Some(bytes) = attachment {
            let payload: JsValue = Uint8Array::from(bytes).buffer().into();
            let _ = Reflect::set(&message, &"payload".into(), &payload);
            transfer.push(&payload);
        }
        running
            .worker
            .post_message_with_transfer(&message, &transfer)
            .is_ok()
    }

    fn on_message(&self, generation: u32, data: &JsValue) {
        let field = |name: &str| Reflect::get(data, &name.into()).unwrap_or(JsValue::UNDEFINED);
        if field("booted").is_truthy() {
            let actions = self.with_supervisor(|supervisor| supervisor.booted(generation));
            return self.run(actions, None);
        }
        if !field("fatal").is_undefined() {
            let actions =
                self.with_supervisor(|supervisor| supervisor.fault(generation, Fault::Bootstrap));
            return self.run(actions, None);
        }
        // An oversized or missing header decodes as an empty one and is a fault.
        let header = match field("header").dyn_into::<ArrayBuffer>() {
            Ok(buffer) if buffer.byte_length() as usize <= MAX_HEADER_BYTES => {
                Uint8Array::new(&buffer).to_vec()
            }
            _ => Vec::new(),
        };
        let payload = field("payload");
        let arrived = if payload.is_undefined() || payload.is_null() {
            Arrived::None
        } else if let Some(buffer) = payload.dyn_ref::<ArrayBuffer>() {
            Arrived::Bytes(buffer.byte_length())
        } else if payload.is_instance_of::<ImageBitmap>() {
            Arrived::Bitmap
        } else {
            Arrived::Other
        };
        // An edit acknowledged by a ready worker moves the document on. Edits replayed
        // into a restarted worker are ones the shell already counted.
        let mut acked = false;
        let actions = self.with_supervisor(|supervisor| {
            let before = (supervisor.stage() == Stage::Ready).then(|| supervisor.rev());
            let actions = supervisor.reply(generation, &header, arrived);
            acked = before.is_some_and(|rev| supervisor.rev() > rev);
            actions
        });
        if acked {
            self.0.borrow_mut().acked = true;
        }
        self.run(actions, Some(&payload));
    }

    async fn store(&self) -> Option<IdbPackStore> {
        if !self.0.borrow().store_tried {
            let opened = IdbPackStore::open().await.ok();
            let mut inner = self.0.borrow_mut();
            inner.store_tried = true;
            inner.store = opened;
        }
        self.0.borrow().store.clone()
    }

    fn with_loader(&self, act: impl FnOnce(&mut PackLoader) -> Vec<LoadAction>) -> Vec<LoadAction> {
        self.0
            .borrow_mut()
            .loader
            .as_mut()
            .map(act)
            .unwrap_or_default()
    }

    /// Perform pack loader steps. Each asynchronous step reports back and continues.
    fn load(&self, steps: Vec<LoadAction>) {
        for step in steps {
            let host = self.clone();
            match step {
                LoadAction::ReadCache { id, key } => spawn_local(async move {
                    let result = match host.store().await {
                        Some(store) => store.read(&key).await,
                        None => Err(WebErrorCode::Permission),
                    };
                    let next = host.with_loader(|loader| loader.cache_read(id, result));
                    host.load(next);
                }),
                LoadAction::Fetch {
                    id,
                    path,
                    bypass_cache,
                } => spawn_local(async move {
                    let result = fetch_pack(&path, bypass_cache).await;
                    let next = host.with_loader(|loader| loader.fetched(id, result));
                    host.load(next);
                }),
                LoadAction::Evict { key } => spawn_local(async move {
                    if let Some(store) = host.store().await {
                        let _ = store.evict(&key).await;
                    }
                }),
                LoadAction::Prune { keep } => spawn_local(async move {
                    if let Some(store) = host.store().await {
                        let _ = store.prune(&keep).await;
                    }
                }),
                LoadAction::Put { id, key, bytes } => spawn_local(async move {
                    let stored = match host.store().await {
                        Some(store) => store.put(&key, &bytes).await.is_ok(),
                        None => false,
                    };
                    if !stored {
                        let next = host.with_loader(|loader| loader.put_failed(id));
                        host.load(next);
                    }
                }),
                LoadAction::Deliver {
                    id, bytes, source, ..
                } => {
                    self.0.borrow_mut().pack_source = Some(source);
                    let actions =
                        self.with_supervisor(|supervisor| supervisor.pack_loaded(id, bytes));
                    self.run(actions, None);
                }
                LoadAction::Fail { id, code, .. } => {
                    let actions =
                        self.with_supervisor(|supervisor| supervisor.pack_failed(id, code));
                    self.run(actions, None);
                }
            }
        }
    }
}
