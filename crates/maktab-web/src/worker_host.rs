//! Browser glue between the worker supervisor and a real module worker.
//!
//! This file performs the steps the sans-I/O state machines ask for and nothing else:
//! it starts and terminates workers from pinned paths, posts headers with transferred
//! copies, arms watchdogs, reads and writes the public pack cache and draws frames.
//! Exception text, stacks and message contents never reach telemetry: every browser
//! failure is reduced to a fixed fault kind.

use crate::compositor;
use crate::font_cache::{
    fetch_pack, IdbPackStore, LoadAction, PackLoader, PackSource, ReleaseManifest,
};
use crate::graphemes::diff_edit;
use crate::recovery::DocSource;
use crate::supervisor::{
    apply_text_ops, replay_text, split_text_edit, Arrived, EngineStatus, Fault, HostAction, Stage,
    WorkerSupervisor,
};
use js_sys::{Array, ArrayBuffer, Object, Reflect, Uint8Array};
use leptos::prelude::{request_animation_frame, set_timeout};
use maktab_protocol::web::frame::{
    Caret, Command, PixelMode, Point, Viewport, MAX_COMMAND_TEXT_BYTES, MAX_HEADER_BYTES,
};
use maktab_protocol::web::patch::{Patch, PatchStatus, Selection, TextPoint};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    Event, HtmlCanvasElement, ImageBitmap, MessageEvent, Worker, WorkerOptions, WorkerType,
};

/// Element identifiers owned by the engine panel.
pub const CANVAS_ID: &str = "engineCanvas";
pub const SEMANTICS_ID: &str = "engineSemantics";

/// Furthest the view scrolls, in document pixels. Far past any page the engine lays out.
const MAX_SCROLL: i32 = 4_000_000;

/// Surface used when the canvas has not been laid out yet.
const FALLBACK_SURFACE: (u32, u32) = (640, 160);

/// Something the engine told the shell about the document itself. Unlike
/// [`EngineView`] these carry document content and are never logged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineEvent {
    /// Where a pointer landed, as a logical position.
    Selection(Selection),
    /// A caret was placed, with its paragraph.
    Caret(Caret),
    CaretFailed(WebErrorCode),
    /// The worker acknowledged edits. `idle` when none is left in flight or queued.
    Advanced {
        idle: bool,
    },
    /// The worker refused an edit and left the document as it was.
    Rejected(WebErrorCode),
    /// The document as a file, written by the engine.
    Exported(Vec<u8>),
    ExportFailed(WebErrorCode),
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
    /// First page line of the view, in document pixels.
    pub scroll: i32,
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
            partial: false,
            in_sync: true,
            unsynced: false,
            checkpoint: false,
            busy: false,
            rich: false,
            scroll: 0,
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
    partial: bool,
    /// Vertical scroll of the view, in document pixels.
    scroll: i32,
    /// The engine edits the document in place.
    rich: bool,
    blocks: u32,
    last_view: EngineView,
    on_view: Rc<dyn Fn(EngineView)>,
    on_event: Option<Rc<dyn Fn(EngineEvent)>>,
    /// A ready worker acknowledged an edit, and the shell has not been told yet.
    acked: bool,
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

fn canvas() -> Option<HtmlCanvasElement> {
    web_sys::window()?
        .document()?
        .get_element_by_id(CANVAS_ID)?
        .dyn_into()
        .ok()
}

/// Project a bounded patch as text nodes. Nothing from a worker is parsed as markup.
fn project(patch: &Patch) {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };
    let Some(mirror) = document.get_element_by_id(SEMANTICS_ID) else {
        return;
    };
    for id in &patch.removed {
        if let Some(node) = document.get_element_by_id(&format!("engine-node-{id}")) {
            node.remove();
        }
    }
    for node in &patch.upserts {
        let id = format!("engine-node-{}", node.id);
        let element = match document.get_element_by_id(&id) {
            Some(element) => element,
            None => {
                let Ok(element) = document.create_element("p") else {
                    continue;
                };
                element.set_id(&id);
                if mirror.append_child(&element).is_err() {
                    continue;
                }
                element
            }
        };
        let _ = element.set_attribute("dir", if node.rtl { "rtl" } else { "ltr" });
        element.set_text_content(Some(&node.text));
    }
}

fn clear_surface() {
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
            partial: false,
            scroll: 0,
            rich: false,
            blocks: 0,
            last_view: EngineView::default(),
            on_view: Rc::new(on_view),
            on_event: None,
            acked: false,
        })));
        host.listen("visibilitychange", true, |host| {
            let visible = web_sys::window()
                .and_then(|window| window.document())
                .is_none_or(|document| !document.hidden());
            let actions = host.with_supervisor(|supervisor| supervisor.set_visible(visible));
            host.run(actions, None);
        });
        host.listen("resize", false, EngineHost::measure);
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
        let (view, notify) = {
            let mut inner = self.0.borrow_mut();
            let inner = &mut *inner;
            // Once the engine says it edits the document in place, that holds for the
            // session, also while a restarted worker has not described it again.
            if let Some(meta) = inner.supervisor.as_ref().and_then(WorkerSupervisor::meta) {
                inner.rich = inner.latest.is_none()
                    && inner.format == Some(LocalFormat::Docx)
                    && meta.editable
                    && meta.format == LocalFormat::Docx;
                inner.blocks = meta.blocks;
            }
            let view = match inner.supervisor.as_ref() {
                Some(supervisor) => {
                    let in_sync = inner.shadow == inner.latest;
                    let drafts = !supervisor.drafts().is_empty();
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
                        partial: inner.partial,
                        in_sync,
                        unsynced,
                        busy: !supervisor.is_idle(),
                        rich: inner.rich,
                        blocks: inner.blocks,
                        scroll: inner.scroll,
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
            inner.partial = false;
            inner.scroll = 0;
            inner.rich = false;
            inner.blocks = 0;
        }
        self.run(actions, None);
        let weak = self.weak();
        request_animation_frame(move || {
            if let Some(inner) = weak.upgrade() {
                EngineHost(inner).measure();
            }
        });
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
            inner.blocks = 0;
            inner.scroll = 0;
        }
        clear_surface();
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
            let text = replay_text(inner.base.as_deref()?, supervisor.journal())?;
            inner.shadow = Some(text.clone());
            inner.latest = Some(text.clone());
            text
        };
        self.run(Vec::new(), None);
        Some(text)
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
            let commands = match command {
                Command::Text(edit) => split_text_edit(edit, MAX_COMMAND_TEXT_BYTES)
                    .into_iter()
                    .map(Command::Text)
                    .collect(),
                other => vec![other],
            };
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

    /// Ask which logical position is under a point, in document pixels.
    pub fn hit(&self, point: Point) {
        let actions = self.with_supervisor(|supervisor| supervisor.hit(point));
        self.run(actions, None);
    }

    /// Ask where a caret is. The answer arrives as an event.
    pub fn locate(&self, point: TextPoint) {
        let actions = self.with_supervisor(|supervisor| supervisor.locate(point));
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

    /// Scroll the view to this document line, in document pixels.
    pub fn scroll_to(&self, top: i32) {
        {
            let mut inner = self.0.borrow_mut();
            let top = top.clamp(0, MAX_SCROLL);
            if inner.scroll == top {
                return;
            }
            inner.scroll = top;
        }
        self.measure();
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

    /// Size the backing store to the laid out canvas and request that viewport.
    fn measure(&self) {
        let Some(canvas) = canvas() else {
            return;
        };
        if self.0.borrow().supervisor.is_none() {
            return;
        }
        let ratio = web_sys::window()
            .map_or(1.0, |window| window.device_pixel_ratio())
            .clamp(1.0, 4.0);
        let scaled = |css: i32| (f64::from(css.max(0)) * ratio).round() as u32;
        let (mut w, mut h) = (
            scaled(canvas.client_width()),
            scaled(canvas.client_height()),
        );
        if w == 0 || h == 0 {
            (w, h) = FALLBACK_SURFACE;
        }
        // Keep the visible surface a single tile.
        while u64::from(w) * u64::from(h) > u64::from(compositor::MAX_SURFACE_PX) {
            h /= 2;
        }
        if canvas.width() != w {
            canvas.set_width(w);
        }
        if canvas.height() != h {
            canvas.set_height(h);
        }
        let scroll = f64::from(self.0.borrow().scroll);
        let viewport = Viewport {
            x: 0,
            y: (scroll * ratio).round() as i32,
            w,
            h,
            scale: (ratio * f64::from(Viewport::UNIT_SCALE)) as u32,
            font_epoch: 0,
        };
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
        loop {
            let Some(action) = queue.pop_front() else {
                let more = self.flush_text();
                if more.is_empty() {
                    break;
                }
                queue.extend(more);
                continue;
            };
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
                    header,
                    attachment,
                } => {
                    if !self.post(generation, &header, attachment.as_deref()) {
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
                    let weak = self.weak();
                    set_timeout(
                        move || {
                            if let Some(inner) = weak.upgrade() {
                                let host = EngineHost(inner);
                                let actions = host.with_supervisor(|supervisor| {
                                    supervisor.timed_out(generation, request)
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
                                // A frame whose pixels do not match its own header
                                // came from a broken worker.
                                let drawn = compositor::draw(&canvas, &frame, payload, dx, dy);
                                // What is on screen is this frame, or after a failed
                                // draw not a frame that could be called partial.
                                self.0.borrow_mut().partial = drawn.is_ok() && frame.partial;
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
                    project(&patch);
                }
                HostAction::EditRejected(code) => {
                    // The worker no longer matches the shell text. Stop sending edits
                    // instead of building on a state the user is not looking at.
                    self.0.borrow_mut().shadow = None;
                    events.push(EngineEvent::Rejected(code));
                }
                HostAction::Exported { .. } => {
                    // The exported file is copied out of the transferred buffer. It
                    // goes to the session and from there only to a local save.
                    let bytes = payload
                        .filter(|_| !consumed)
                        .and_then(|payload| payload.dyn_ref::<ArrayBuffer>())
                        .map(|buffer| Uint8Array::new(buffer).to_vec());
                    consumed = true;
                    events.push(match bytes {
                        Some(bytes) => EngineEvent::Exported(bytes),
                        None => EngineEvent::ExportFailed(WebErrorCode::BadFrame),
                    });
                }
                HostAction::ExportFailed(code) => {
                    consumed = true;
                    events.push(EngineEvent::ExportFailed(code));
                }
                HostAction::Selection(selection) => events.push(EngineEvent::Selection(selection)),
                HostAction::Caret(caret) => events.push(EngineEvent::Caret(caret)),
                HostAction::CaretFailed(code) => events.push(EngineEvent::CaretFailed(code)),
                HostAction::Status(_) => {}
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
            events.push(EngineEvent::Advanced { idle });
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
