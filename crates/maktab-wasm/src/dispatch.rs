//! The single-threaded request dispatcher shared by all five worker builds.
//!
//! Every request is fully validated before anything changes: header framing, protocol
//! version, session, generation, request order, attachment kind and length, command
//! family and base revision. A rejected request leaves the session exactly as it was.

use crate::fonts::FontStore;
use crate::limits::{duration_bucket, Limits};
use crate::pixels::{self, Surface};
use maktab_protocol::web::frame::{
    check_attachment, engine_release, paragraphs_tag, Attachment, Caps, Caret, CaretAsk,
    CaretRequest, CaretView, CellAt, Command, CommandFamily, Envelope, EnvelopeHead, FrameMeta,
    Meta, Op, PixelMode, Point, Reply, Request, Typed, Viewport, Window, PROTOCOL_VERSION,
};
use maktab_protocol::web::line::{LineAsk, LineView};
use maktab_protocol::web::pack::PackId;
use maktab_protocol::web::patch::{Patch, PatchStatus, Selection, TextPoint};
use maktab_protocol::web::pdf::{
    PageSlotId, PageSummary, PdfDocumentSummary, PdfReply, PdfRequest, PdfSearchQuery,
    PdfSearchResults, PdfTileRequest, UnlockInput,
};
use maktab_protocol::web::scene::{
    Redraw, Redrawn, RedrawnArea, ScenePoint, SceneReply, SceneRequest, SceneTarget, SceneTrial,
    TextStyle,
};
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, ColId, GridEdge, GridHit, GridNavDirection, GridPatch, GridViewport,
    RowId, SheetId, SheetRange, SheetReply, SheetRequest, WorkbookSummary,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_protocol::{OperationId, RequestId};
use maktab_telemetry::LocalWebContext;
use std::collections::VecDeque;
use uuid::Uuid;

/// Areas of a picture that changed, and their pixels if there are any.
pub type Changed = (Vec<RedrawnArea>, Option<Surface>);

/// One engine document behind the dispatcher.
///
/// `apply` must be atomic: it either commits the whole operation or returns an error
/// with the document untouched.
pub trait EngineSession {
    fn open(&mut self, format: LocalFormat, bytes: &[u8]) -> Result<Meta, WebErrorCode>;
    fn create(&mut self, rtl: bool) -> Result<Meta, WebErrorCode>;
    /// A blank document of `format`. Only an engine that can write the format back
    /// creates one.
    fn create_as(&mut self, format: LocalFormat, rtl: bool) -> Result<Meta, WebErrorCode> {
        let _ = (format, rtl);
        Err(WebErrorCode::Unsupported)
    }
    /// Where a caret is and the paragraph it is in. Engines without paragraph text
    /// have no carets.
    fn locate(&self, point: TextPoint, fonts: &FontStore) -> Result<Caret, WebErrorCode> {
        let _ = (point, fonts);
        Err(WebErrorCode::Unsupported)
    }
    /// Where a press or a key brings the caret, and what is selected then.
    fn caret(&mut self, ask: &CaretRequest, fonts: &FontStore) -> Result<CaretView, WebErrorCode> {
        let _ = (ask, fonts);
        Err(WebErrorCode::Unsupported)
    }
    /// The text of a selection.
    fn copy_text(
        &mut self,
        cell: Option<CellAt>,
        selection: Selection,
        fonts: &FontStore,
    ) -> Result<String, WebErrorCode> {
        let _ = (cell, selection, fonts);
        Err(WebErrorCode::Unsupported)
    }
    fn apply(&mut self, op: &Op, fonts: &FontStore) -> Result<Patch, WebErrorCode>;
    fn paint(
        &mut self,
        view: Viewport,
        limits: &Limits,
        fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode>;
    fn describe(&self, window: Window, fonts: &FontStore) -> Result<Patch, WebErrorCode>;
    fn hit(&self, point: Point, fonts: &FontStore) -> Result<Selection, WebErrorCode>;
    fn export(&self, format: LocalFormat) -> Result<Vec<u8>, WebErrorCode>;
    /// The file [`Self::export`] made in `format` goes to the user, who has agreed to
    /// what it lost. [`Self::scene_losses`] tells only what is new after that.
    fn exported(&mut self, _format: LocalFormat) {}
    /// Drop the document and every buffer derived from it.
    fn close(&mut self);

    /// Millisecond clock shared with the dispatcher for duration buckets.
    fn set_clock(&mut self, _clock: fn() -> u64) {}

    /// Signal cooperative cancellation for in-flight or superseded work.
    fn cancel_work(&mut self) {}

    /// Clear cooperative cancellation before starting fresh work.
    fn reset_cancel(&mut self) {}

    fn pdf_inspect(&self) -> Result<PdfDocumentSummary, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn pdf_page_meta(&self, _index: u32) -> Result<PageSummary, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn pdf_page_meta_by_slot(&self, _slot: PageSlotId) -> Result<(u32, PageSummary), WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn pdf_unlock(&mut self, _input: &UnlockInput) -> Result<PdfDocumentSummary, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn pdf_search(&self, _query: &PdfSearchQuery) -> Result<PdfSearchResults, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn pdf_render_tile(
        &mut self,
        _req: &PdfTileRequest,
        _limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_inspect(&self) -> Result<WorkbookSummary, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_sync_viewport(&mut self, _vp: &GridViewport) -> Result<GridPatch, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_hit_test(
        &self,
        _vp: &GridViewport,
        _x_px: i32,
        _y_px: i32,
    ) -> Result<GridHit, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_clipboard(&mut self, _source: SheetRange, _cut: bool) -> Result<String, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_cell_detail(&self, _at: CellRef) -> Result<CellDetail, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_export_delimited(
        &self,
        _sheet: SheetId,
        _delimiter: u8,
    ) -> Result<Vec<u8>, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    #[allow(clippy::too_many_arguments)]
    fn sheet_find_edge(
        &self,
        _sheet: SheetId,
        _from_row: RowId,
        _from_col: ColId,
        _direction: GridNavDirection,
        _extend: bool,
        _nav_epoch: u32,
        _nav_seq: u64,
    ) -> Result<GridEdge, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn sheet_extend_selection(
        &self,
        _sheet: SheetId,
        _anchor: (RowId, ColId),
        _from: (RowId, ColId),
        _direction: GridNavDirection,
        _nav_epoch: u32,
        _nav_seq: u64,
    ) -> Result<GridEdge, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// What a side panel shows. `bytes` is what came with the question.
    fn studio_ask(&mut self, _ask: &StudioAsk, _bytes: &[u8]) -> Result<StudioView, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// One document with a letter for each of `count` recipients.
    fn studio_letters(
        &mut self,
        _first: u32,
        _count: u32,
        _arabic: bool,
    ) -> Result<Vec<u8>, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn scene_inspect(&self) -> Result<SceneReply, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn scene_slide_detail(
        &self,
        _slide: u64,
    ) -> Result<maktab_protocol::web::scene::SlideDetail, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn scene_hit_test(
        &self,
        _page_or_slide: u64,
        _point: ScenePoint,
    ) -> Result<Option<SceneTarget>, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// What the opened file has that a save as it is now leaves out, one a line. Empty
    /// when there is nothing new to ask about. For a diagram that is what the last saved
    /// file was without already. A deck never forgets what an edit lost once it was saved
    /// that way, not even when a later file had it again: that is the rule of the engine,
    /// on the desktop too (Shara2e7 #210).
    fn scene_losses(&self, _rtl: bool) -> Result<String, WebErrorCode> {
        Ok(String::new())
    }

    /// Draw the page without the text of `target` from now on, and say how that text
    /// is drawn. `None` draws every text again.
    fn scene_edit_text(
        &mut self,
        _target: Option<SceneTarget>,
    ) -> Result<Option<TextStyle>, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// The handles of a connector. `None` when it is not there, or is locked.
    fn scene_line(&mut self, _ask: &LineAsk) -> Result<Option<LineView>, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn scene_render_slide(
        &mut self,
        _slide: u64,
        _long_edge: u32,
        _is_thumb: bool,
        _limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    fn scene_render_page(
        &mut self,
        _page: u32,
        _view: Viewport,
        _trial: Option<&SceneTrial>,
        _limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// One of several pictures of a page that are shown side by side.
    fn scene_render_tile(
        &mut self,
        _page: u32,
        _view: Viewport,
        _picture: u32,
        _limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Surface, WebErrorCode> {
        Err(WebErrorCode::Unsupported)
    }

    /// The areas of such a picture that are not the same any more, side by side in one
    /// surface, which is there if there are any. `None`: all of it has to be drawn again.
    fn scene_redraw(
        &mut self,
        _ask: &Redraw,
        _limits: &Limits,
        _fonts: &FontStore,
    ) -> Result<Option<Changed>, WebErrorCode> {
        Ok(None)
    }
}

/// The attachment that actually arrived with a header.
#[derive(Clone, Copy, Debug)]
pub enum Inbound<'a> {
    None,
    Bytes(&'a [u8]),
    /// Any other transferable, or a buffer over the engine input ceiling.
    Invalid,
}

/// The attachment to transfer with a reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Payload {
    None,
    /// An owned buffer, transferred as an `ArrayBuffer`.
    Bytes(Vec<u8>),
    /// Straight RGBA8 to be painted into a worker canvas and transferred as a bitmap.
    Pixels {
        rgba: Vec<u8>,
        w: u32,
        h: u32,
    },
}

/// One reply ready to post.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outbound {
    pub header: Vec<u8>,
    pub payload: Payload,
}

struct Link {
    session: [u8; 16],
    generation: u32,
    last_request: u32,
    pixel: PixelMode,
    /// The shell reads what paragraphs are set to.
    paragraphs: bool,
}

struct AppliedOp {
    id: [u8; 16],
    digest: [u8; 32],
    next: u32,
    patch: Patch,
}

pub struct Dispatcher<E: EngineSession> {
    engine: WebEngine,
    release: [u8; 32],
    limits: Limits,
    document: E,
    fonts: FontStore,
    link: Option<Link>,
    bitmap_capable: bool,
    clock: fn() -> u64,
    open: bool,
    rev: u32,
    applied: VecDeque<AppliedOp>,
    leases: Vec<(u32, usize)>,
    next_lease: u32,
    latest_pdf_view: u32,
}

fn no_clock() -> u64 {
    0
}

fn op_digest(op: &Op) -> [u8; 32] {
    // A throwaway envelope gives the canonical encoding of the operation.
    let bytes = Envelope {
        v: PROTOCOL_VERSION,
        session: [0; 16],
        generation: 0,
        request: 0,
        rev: 0,
        view: 0,
        body: Request::Apply(op.clone()),
    }
    .encode()
    .unwrap_or_default();
    crate::fonts::sha256(&bytes)
}

impl<E: EngineSession> Dispatcher<E> {
    pub fn new(engine: WebEngine, release: [u8; 32], document: E) -> Self {
        Self {
            engine,
            release,
            limits: Limits::for_engine(engine),
            document,
            fonts: FontStore::new(),
            link: None,
            bitmap_capable: false,
            clock: no_clock,
            open: false,
            rev: 0,
            applied: VecDeque::new(),
            leases: Vec::new(),
            next_lease: 1,
            latest_pdf_view: 0,
        }
    }

    /// Result of the worker realm's own end-to-end bitmap probe.
    pub fn set_bitmap_capable(&mut self, capable: bool) {
        self.bitmap_capable = capable;
    }

    /// Millisecond clock used only for duration buckets.
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
        self.document.set_clock(clock);
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn rev(&self) -> u32 {
        self.rev
    }

    pub fn fonts(&self) -> &FontStore {
        &self.fonts
    }

    pub fn document(&self) -> &E {
        &self.document
    }

    /// Frames the shell still holds.
    pub fn live_leases(&self) -> usize {
        self.leases.len()
    }

    fn live_frame_bytes(&self) -> usize {
        self.leases.iter().map(|(_, bytes)| bytes).sum()
    }

    fn context(head: &EnvelopeHead, op: Option<&[u8; 16]>) -> LocalWebContext {
        // Ephemeral correlation only: the random session nonce plus the request counter.
        let mut request = head.session;
        for (slot, byte) in request[12..].iter_mut().zip(head.request.to_be_bytes()) {
            *slot ^= byte;
        }
        LocalWebContext {
            request_id: RequestId(Uuid::from_bytes(request)),
            op_id: OperationId(op.map_or(Uuid::nil(), |id| Uuid::from_bytes(*id))),
        }
    }

    fn encode(&self, head: EnvelopeHead, reply: Reply, payload: Payload) -> Outbound {
        let mut envelope = head.with(reply);
        envelope.rev = self.rev;
        match envelope.encode() {
            Ok(header) => Outbound { header, payload },
            Err(code) => {
                // Only an oversized patch can be trimmed without losing an already-committed op.
                if let Reply::Applied { patch, .. } | Reply::Semantics(patch) = &mut envelope.body {
                    patch.upserts.clear();
                    patch.removed.clear();
                    patch.status = PatchStatus::Partial;
                    if let Ok(header) = envelope.encode() {
                        return Outbound { header, payload };
                    }
                }
                // Any other oversized reply must become Reply::Failed(Limit), never an empty header
                // (which the supervisor would treat as a worker crash loop).
                let mut failed = head.with(Reply::Failed {
                    code: if code == WebErrorCode::Limit {
                        WebErrorCode::Limit
                    } else {
                        code
                    },
                    retryable: false,
                });
                failed.rev = self.rev;
                Outbound {
                    header: failed
                        .encode()
                        .expect("Reply::Failed always fits inside MAX_HEADER_BYTES"),
                    payload: Payload::None,
                }
            }
        }
    }

    fn fail(&self, head: EnvelopeHead, code: WebErrorCode, retryable: bool) -> Outbound {
        self.encode(head, Reply::Failed { code, retryable }, Payload::None)
    }

    /// Handle one message. Returns the reply to post, if the request has one.
    pub fn handle(&mut self, header: &[u8], attachment: Inbound<'_>) -> Option<Outbound> {
        let envelope = match Envelope::<Request>::decode(header) {
            Ok(envelope) => envelope,
            Err(code) => {
                let head = EnvelopeHead::peek(header).unwrap_or(EnvelopeHead {
                    v: PROTOCOL_VERSION,
                    session: [0; 16],
                    generation: 0,
                    request: 0,
                    rev: 0,
                    view: 0,
                });
                return Some(self.fail(head, code, false));
            }
        };
        let head = envelope.head();
        let actual = match attachment {
            Inbound::None => Attachment::None,
            Inbound::Bytes(bytes) => match u32::try_from(bytes.len()) {
                Ok(len) if u64::from(len) <= self.limits.max_input_bytes => Attachment::Bytes(len),
                _ => return Some(self.fail(head, WebErrorCode::Limit, false)),
            },
            Inbound::Invalid => return Some(self.fail(head, WebErrorCode::BadFrame, false)),
        };
        if check_attachment(envelope.body.expected_attachment(), actual).is_err() {
            return Some(self.fail(head, WebErrorCode::BadFrame, false));
        }

        match (&mut self.link, &envelope.body) {
            (None, Request::Hello { .. }) => {}
            (None, _) => return Some(self.fail(head, WebErrorCode::BadFrame, false)),
            (Some(link), _) => {
                // A foreign session, a stale generation, a replayed request and a
                // second handshake are all rejected before the body is looked at.
                if link.session != head.session
                    || link.generation != head.generation
                    || head.request <= link.last_request
                    || matches!(envelope.body, Request::Hello { .. })
                {
                    return Some(self.fail(head, WebErrorCode::BadFrame, false));
                }
                link.last_request = head.request;
            }
        }

        let bytes = match attachment {
            Inbound::Bytes(bytes) => bytes,
            _ => &[],
        };
        self.dispatch(head, envelope.body, bytes)
    }

    fn dispatch(&mut self, head: EnvelopeHead, request: Request, bytes: &[u8]) -> Option<Outbound> {
        let started = (self.clock)();
        if !matches!(request, Request::Cancel(_) | Request::Close) {
            self.document.reset_cancel();
        }
        let result = match request {
            Request::Hello {
                engine,
                release,
                bitmap,
            } => self.hello(head, engine, release, bitmap),
            Request::Install(pack) => {
                let outcome = self.fonts.install(&pack, bytes);
                let _guard = Self::context(&head, None).span().entered();
                match outcome {
                    Ok(installed) => {
                        tracing::info!(
                            name: "pack.verify",
                            engine = self.engine.as_str(),
                            generation = head.generation,
                            pack_id = pack.id.as_str(),
                            byte_len = pack.br_len,
                            outcome = "ok",
                            "font pack installed"
                        );
                        Ok((Reply::Installed(installed.id), Payload::None))
                    }
                    Err(code) => {
                        tracing::warn!(
                            name: "pack.verify",
                            engine = self.engine.as_str(),
                            generation = head.generation,
                            pack_id = pack.id.as_str(),
                            byte_len = pack.br_len,
                            outcome = "failed",
                            code = code.as_str(),
                            "font pack rejected"
                        );
                        Err(code)
                    }
                }
            }
            Request::Open { format, .. } => {
                let _guard = Self::context(&head, None).span().entered();
                self.open_document(|doc| doc.open(format, bytes))
            }
            Request::New { rtl } => {
                let _guard = Self::context(&head, None).span().entered();
                self.open_document(|doc| doc.create(rtl))
            }
            Request::Create { format, rtl } => {
                let _guard = Self::context(&head, None).span().entered();
                self.open_document(|doc| doc.create_as(format, rtl))
            }
            Request::Locate(point) => self
                .opened()
                .and_then(|()| self.document.locate(point, &self.fonts))
                .map(|caret| (Reply::Caret(caret), Payload::None)),
            Request::Caret(CaretRequest {
                cell,
                ask: CaretAsk::Copy(selection),
                ..
            }) => self.opened().and_then(|()| {
                let text = self.document.copy_text(cell, selection, &self.fonts)?;
                if text.len() > self.limits.max_export_bytes {
                    return Err(WebErrorCode::Limit);
                }
                let len = u32::try_from(text.len()).map_err(|_| WebErrorCode::Limit)?;
                Ok((Reply::Bytes { len }, Payload::Bytes(text.into_bytes())))
            }),
            Request::Caret(ask) => self
                .opened()
                .and_then(|()| self.document.caret(&ask, &self.fonts))
                .map(|mut view| {
                    // A shell that did not ask for it cannot read it.
                    if !self.link.as_ref().is_some_and(|link| link.paragraphs) {
                        view.look = None;
                    }
                    (Reply::View(Box::new(view)), Payload::None)
                }),
            Request::Apply(op) => self.apply(&head, &op),
            Request::Paint(view) => self.paint(&head, view, started),
            Request::Hit(point) => self
                .opened()
                .and_then(|()| self.document.hit(point, &self.fonts))
                .map(|selection| (Reply::Selection(selection), Payload::None)),
            Request::Describe(window) => self.opened().and_then(|()| {
                let mut patch = self.document.describe(window, &self.fonts)?;
                patch.rev = self.rev;
                patch.view = head.view;
                Ok((Reply::Semantics(bounded(patch)), Payload::None))
            }),
            Request::Export(format) => self.opened().and_then(|()| {
                let _guard = Self::context(&head, None).span().entered();
                let bytes = self.document.export(format)?;
                if bytes.len() > self.limits.max_export_bytes {
                    return Err(WebErrorCode::Limit);
                }
                let len = u32::try_from(bytes.len()).map_err(|_| WebErrorCode::Limit)?;
                self.document.exported(format);
                Ok((Reply::Bytes { len }, Payload::Bytes(bytes)))
            }),
            // Signal cooperative cancellation for any superseded render or search work.
            Request::Cancel(_) => {
                self.document.cancel_work();
                return None;
            }
            Request::Release(lease) => {
                let Some(index) = self.leases.iter().position(|(id, _)| *id == lease) else {
                    return Some(self.fail(head, WebErrorCode::BadFrame, false));
                };
                self.leases.swap_remove(index);
                return None;
            }
            Request::Close => {
                self.document.cancel_work();
                self.document.close();
                self.link = None;
                self.open = false;
                self.rev = 0;
                self.latest_pdf_view = 0;
                self.applied.clear();
                self.leases.clear();
                Ok((Reply::Closed, Payload::None))
            }
            Request::Pdf(pdf) => self.handle_pdf(&head, pdf, started),
            Request::Sheet(sheet) => self.handle_sheet(&head, sheet),
            Request::Scene(scene) => self.handle_scene(&head, scene, started),
            Request::Studio(ask) => self.handle_studio(&head, &ask, bytes, started),
        };
        Some(match result {
            Ok((reply, payload)) => self.encode(head, reply, payload),
            Err(code) => {
                let retryable = matches!(code, WebErrorCode::Conflict | WebErrorCode::TimedOut);
                self.fail(head, code, retryable)
            }
        })
    }

    fn opened(&self) -> Result<(), WebErrorCode> {
        if self.open {
            Ok(())
        } else {
            Err(WebErrorCode::Conflict)
        }
    }

    fn hello(
        &mut self,
        head: EnvelopeHead,
        engine: WebEngine,
        release: [u8; 32],
        bitmap: bool,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if engine != self.engine {
            return Err(WebErrorCode::Unsupported);
        }
        let paragraphs = engine == WebEngine::Nosos && release == paragraphs_tag(self.release);
        if release != engine_release(engine, self.release) && !paragraphs {
            return Err(WebErrorCode::BadVersion);
        }
        let pixel = if bitmap && self.bitmap_capable {
            PixelMode::Bitmap
        } else {
            PixelMode::StraightRgba8
        };
        self.link = Some(Link {
            session: head.session,
            generation: head.generation,
            last_request: head.request,
            pixel,
            paragraphs,
        });
        let _guard = Self::context(&head, None).span().entered();
        tracing::info!(
            name: "worker.start",
            engine = self.engine.as_str(),
            generation = head.generation,
            mode = pixel.as_str(),
            outcome = "ok",
            "worker ready"
        );
        Ok((
            Reply::Ready(Caps {
                engine: self.engine,
                // What both sides agreed on.
                release,
                pixel,
                frame_credits: self.limits.frame_credits,
                max_surface_px: self.limits.max_surface_px,
            }),
            Payload::None,
        ))
    }

    fn open_document(
        &mut self,
        open: impl FnOnce(&mut E) -> Result<Meta, WebErrorCode>,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if self.open {
            return Err(WebErrorCode::Conflict);
        }
        // A missing Base pack blocks every layout that depends on it.
        if !self.fonts.has(PackId::Base) {
            return Ok((Reply::NeedPack(PackId::Base), Payload::None));
        }
        let meta = open(&mut self.document)?;
        self.open = true;
        self.rev = 0;
        self.latest_pdf_view = 0;
        Ok((Reply::Opened(meta), Payload::None))
    }

    fn apply(&mut self, head: &EnvelopeHead, op: &Op) -> Result<(Reply, Payload), WebErrorCode> {
        self.opened()?;
        if op.command.family() != CommandFamily::of_engine(self.engine) {
            return Err(WebErrorCode::Unsupported);
        }
        if let Command::Text(edit) | Command::Type(Typed { edit, .. }) = &op.command {
            if edit.end < edit.start {
                return Err(WebErrorCode::BadFrame);
            }
        }
        if let Command::Pdf(edit) = &op.command {
            if !edit.is_within_limits() {
                return Err(WebErrorCode::BadFrame);
            }
        }
        if let Command::Grid(edit) = &op.command {
            if !edit.is_within_limits() {
                return Err(WebErrorCode::BadFrame);
            }
        }
        if let Command::Studio(edit) = &op.command {
            if edit.engine() != self.engine {
                return Err(WebErrorCode::Unsupported);
            }
            if !edit.is_within_limits() {
                return Err(WebErrorCode::BadFrame);
            }
        }
        let digest = op_digest(op);
        if let Some(done) = self.applied.iter().find(|done| done.id == op.id) {
            // A retry of an acknowledged operation returns the same acknowledgement.
            // The same identifier with different content must never be applied.
            if done.digest != digest {
                return Ok((
                    Reply::Failed {
                        code: WebErrorCode::Conflict,
                        retryable: false,
                    },
                    Payload::None,
                ));
            }
            return Ok((
                Reply::Applied {
                    id: done.id,
                    next: done.next,
                    patch: done.patch.clone(),
                },
                Payload::None,
            ));
        }
        if head.rev != self.rev {
            return Err(WebErrorCode::Conflict);
        }
        // A change that stands for several edits moves on by all of them, so a log that
        // joined them ends at the revision the shell knows.
        let steps = match &op.command {
            Command::SceneOp(op) => op.steps(),
            _ => 1,
        };
        let next = self.rev.checked_add(steps).ok_or(WebErrorCode::Limit)?;
        let mut patch = {
            let _guard = Self::context(head, Some(&op.id)).span().entered();
            let started = (self.clock)();
            let applied = self.document.apply(op, &self.fonts);
            if matches!(op.command, Command::Studio(_)) {
                let code = applied.as_ref().err().copied();
                self.log_studio("studio.edit", started, 0, code);
            }
            applied?
        };
        // The transport revision advances on every commit, including an undo.
        self.rev = next;
        patch.rev = next;
        patch.view = head.view;
        let patch = bounded(patch);
        if self.applied.len() >= self.limits.max_cached_ops {
            self.applied.pop_front();
        }
        self.applied.push_back(AppliedOp {
            id: op.id,
            digest,
            next,
            patch: patch.clone(),
        });
        Ok((
            Reply::Applied {
                id: op.id,
                next,
                patch,
            },
            Payload::None,
        ))
    }

    fn paint(
        &mut self,
        head: &EnvelopeHead,
        view: Viewport,
        started: u64,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        self.opened()?;
        if !self.fonts.has(PackId::Base) {
            return Ok((Reply::NeedPack(PackId::Base), Payload::None));
        }
        let len = pixels::checked_len(view.w, view.h, self.limits.max_surface_px)?;
        // Outstanding frames count against admission. The shell must return a lease
        // before it can be given another frame.
        if self.leases.len() >= usize::from(self.limits.frame_credits)
            || self.live_frame_bytes() + len > self.limits.max_frame_cache_bytes
        {
            return Err(WebErrorCode::Conflict);
        }
        let surface = self.document.paint(view, &self.limits, &self.fonts)?;
        if surface.w != view.w || surface.h != view.h {
            return Err(WebErrorCode::BadFrame);
        }
        let partial = surface.partial;
        let rgba = pixels::into_straight_rgba8(surface, self.limits.max_surface_px)?;
        let lease = self.next_lease;
        self.next_lease = self.next_lease.wrapping_add(1).max(1);
        self.leases.push((lease, rgba.len()));
        let mode = self
            .link
            .as_ref()
            .map_or(PixelMode::StraightRgba8, |link| link.pixel);
        let frame = FrameMeta {
            lease,
            x: view.x,
            y: view.y,
            w: view.w,
            h: view.h,
            stride: view.w * 4,
            partial,
            mode,
        };
        let _guard = Self::context(head, None).span().entered();
        tracing::info!(
            name: "render.frame",
            engine = self.engine.as_str(),
            generation = head.generation,
            mode = mode.as_str(),
            byte_len = rgba.len() as u64,
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            outcome = "ok",
            "frame rendered"
        );
        let payload = match mode {
            PixelMode::Bitmap => Payload::Pixels {
                rgba,
                w: view.w,
                h: view.h,
            },
            PixelMode::StraightRgba8 => Payload::Bytes(rgba),
        };
        Ok((Reply::Frame(frame), payload))
    }

    fn handle_pdf(
        &mut self,
        head: &EnvelopeHead,
        pdf: PdfRequest,
        started: u64,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if self.engine != WebEngine::Wathaeq {
            return Err(WebErrorCode::Unsupported);
        }
        self.opened()?;
        let _guard = Self::context(head, None).span().entered();
        match pdf {
            PdfRequest::Inspect => self
                .document
                .pdf_inspect()
                .map(|doc| (Reply::Pdf(PdfReply::Document(doc)), Payload::None)),
            PdfRequest::PageMeta { index } => self.document.pdf_page_meta(index).map(|page| {
                (
                    Reply::Pdf(PdfReply::PageMeta { index, page }),
                    Payload::None,
                )
            }),
            PdfRequest::PageMetaBySlot(slot) => {
                self.document
                    .pdf_page_meta_by_slot(slot)
                    .map(|(index, page)| {
                        (
                            Reply::Pdf(PdfReply::PageMeta { index, page }),
                            Payload::None,
                        )
                    })
            }
            PdfRequest::Unlock(input) => self
                .document
                .pdf_unlock(&input)
                .map(|doc| (Reply::Pdf(PdfReply::Document(doc)), Payload::None)),
            PdfRequest::Search(query) => self
                .document
                .pdf_search(&query)
                .map(|res| (Reply::Pdf(PdfReply::SearchResults(res)), Payload::None)),
            PdfRequest::RenderTile(req) => {
                if head.view < self.latest_pdf_view {
                    return Err(WebErrorCode::Cancelled);
                }
                self.latest_pdf_view = head.view;
                if !self.fonts.has(PackId::Base) {
                    return Ok((Reply::NeedPack(PackId::Base), Payload::None));
                }
                let len = pixels::checked_len(
                    req.region.width,
                    req.region.height,
                    self.limits.max_surface_px,
                )?;
                if self.leases.len() >= usize::from(self.limits.frame_credits)
                    || self.live_frame_bytes() + len > self.limits.max_frame_cache_bytes
                {
                    return Err(WebErrorCode::Conflict);
                }
                let surface = self
                    .document
                    .pdf_render_tile(&req, &self.limits, &self.fonts)?;
                let Surface { w, h, partial, .. } = surface;
                let rgba = pixels::into_straight_rgba8(surface, self.limits.max_surface_px)?;
                let lease = self.next_lease;
                self.next_lease = self.next_lease.wrapping_add(1).max(1);
                self.leases.push((lease, rgba.len()));
                let mode = self
                    .link
                    .as_ref()
                    .map_or(PixelMode::StraightRgba8, |link| link.pixel);
                let frame = FrameMeta {
                    lease,
                    x: req.canvas_x,
                    y: req.canvas_y,
                    w,
                    h,
                    stride: w * 4,
                    partial,
                    mode,
                };
                tracing::info!(
                    name: "render.frame",
                    engine = self.engine.as_str(),
                    generation = head.generation,
                    mode = mode.as_str(),
                    byte_len = rgba.len() as u64,
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "ok",
                    "frame rendered"
                );
                let payload = match mode {
                    PixelMode::Bitmap => Payload::Pixels { rgba, w, h },
                    PixelMode::StraightRgba8 => Payload::Bytes(rgba),
                };
                Ok((Reply::Frame(frame), payload))
            }
        }
    }

    fn handle_sheet(
        &mut self,
        head: &EnvelopeHead,
        sheet: SheetRequest,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if self.engine != WebEngine::Jadawel {
            return Err(WebErrorCode::Unsupported);
        }
        self.opened()?;
        let _guard = Self::context(head, None).span().entered();
        match sheet {
            SheetRequest::Inspect => self
                .document
                .sheet_inspect()
                .map(|wb| (Reply::Sheet(SheetReply::Workbook(wb)), Payload::None)),
            SheetRequest::SyncViewport(vp) => self
                .document
                .sheet_sync_viewport(&vp)
                .map(|grid| (Reply::Sheet(SheetReply::Grid(grid)), Payload::None)),
            SheetRequest::HitTest {
                viewport,
                x_px,
                y_px,
            } => self
                .document
                .sheet_hit_test(&viewport, x_px, y_px)
                .map(|hit| (Reply::Sheet(SheetReply::Hit(hit)), Payload::None)),
            SheetRequest::Clipboard { source, cut } => {
                if head.rev != self.rev {
                    return Err(WebErrorCode::Conflict);
                }
                self.document
                    .sheet_clipboard(source, cut)
                    .map(|text| (Reply::Sheet(SheetReply::Clipboard(text)), Payload::None))
            }
            SheetRequest::CellDetail { at } => self
                .document
                .sheet_cell_detail(at)
                .map(|detail| (Reply::Sheet(SheetReply::Cell(detail)), Payload::None)),
            SheetRequest::ExportDelimited { sheet, delimiter } => {
                let bytes = self.document.sheet_export_delimited(sheet, delimiter)?;
                if bytes.len() > self.limits.max_export_bytes {
                    return Err(WebErrorCode::Limit);
                }
                let len = u32::try_from(bytes.len()).map_err(|_| WebErrorCode::Limit)?;
                Ok((Reply::Bytes { len }, Payload::Bytes(bytes)))
            }
            SheetRequest::FindEdge {
                sheet,
                from_row,
                from_col,
                direction,
                extend,
                nav_epoch,
                nav_seq,
            } => self
                .document
                .sheet_find_edge(
                    sheet, from_row, from_col, direction, extend, nav_epoch, nav_seq,
                )
                .map(|edge| (Reply::Sheet(SheetReply::Edge(edge)), Payload::None)),
            SheetRequest::ExtendSelection {
                sheet,
                anchor_row,
                anchor_col,
                from_row,
                from_col,
                direction,
                nav_epoch,
                nav_seq,
            } => self
                .document
                .sheet_extend_selection(
                    sheet,
                    (anchor_row, anchor_col),
                    (from_row, from_col),
                    direction,
                    nav_epoch,
                    nav_seq,
                )
                .map(|edge| (Reply::Sheet(SheetReply::Edge(edge)), Payload::None)),
        }
    }

    /// A side panel was asked something or changed something. Only that, how it went and
    /// how long it took are logged, never what it was about.
    fn log_studio(&self, event: &str, started: u64, byte_len: usize, code: Option<WebErrorCode>) {
        let engine = self.engine.as_str();
        let duration_bucket = duration_bucket((self.clock)().saturating_sub(started));
        let byte_len = byte_len as u64;
        match (event, code) {
            ("studio.edit", None) => tracing::info!(
                name: "studio.edit",
                engine,
                duration_bucket,
                outcome = "ok",
                "panel edit applied"
            ),
            ("studio.edit", Some(code)) => tracing::warn!(
                name: "studio.edit",
                engine,
                duration_bucket,
                outcome = "failed",
                code = code.as_str(),
                "panel edit refused"
            ),
            (_, None) => tracing::info!(
                name: "studio.ask",
                engine,
                byte_len,
                duration_bucket,
                outcome = "ok",
                "panel answered"
            ),
            (_, Some(code)) => tracing::warn!(
                name: "studio.ask",
                engine,
                byte_len,
                duration_bucket,
                outcome = "failed",
                code = code.as_str(),
                "panel question refused"
            ),
        }
    }

    fn handle_studio(
        &mut self,
        head: &EnvelopeHead,
        ask: &StudioAsk,
        bytes: &[u8],
        started: u64,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if ask.engine() != self.engine {
            return Err(WebErrorCode::Unsupported);
        }
        self.opened()?;
        let _guard = Self::context(head, None).span().entered();
        let answer = match *ask {
            StudioAsk::Letters {
                first,
                count,
                arabic,
            } => self
                .document
                .studio_letters(first, count, arabic)
                .and_then(|letters| {
                    if letters.len() > self.limits.max_export_bytes {
                        return Err(WebErrorCode::Limit);
                    }
                    let len = u32::try_from(letters.len()).map_err(|_| WebErrorCode::Limit)?;
                    Ok((Reply::Bytes { len }, Payload::Bytes(letters)))
                }),
            _ => self
                .document
                .studio_ask(ask, bytes)
                .map(|view| (Reply::Studio(view), Payload::None)),
        };
        let byte_len = match &answer {
            Ok((Reply::Bytes { len }, _)) => *len as usize,
            _ => bytes.len(),
        };
        self.log_studio(
            "studio.ask",
            started,
            byte_len,
            answer.as_ref().err().copied(),
        );
        answer
    }

    fn handle_scene(
        &mut self,
        head: &EnvelopeHead,
        scene: SceneRequest,
        started: u64,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        if !matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7) {
            return Err(WebErrorCode::Unsupported);
        }
        self.opened()?;
        let _guard = Self::context(head, None).span().entered();
        match scene {
            SceneRequest::Inspect => self
                .document
                .scene_inspect()
                .map(|reply| (Reply::Scene(reply), Payload::None)),
            SceneRequest::SlideDetail { slide } => self
                .document
                .scene_slide_detail(slide)
                .map(|detail| (Reply::Scene(SceneReply::SlideDetail(detail)), Payload::None)),
            SceneRequest::EditText(target) => self
                .document
                .scene_edit_text(target)
                .map(|style| (Reply::Scene(SceneReply::TextStyle(style)), Payload::None)),
            SceneRequest::Line(ask) => self.document.scene_line(&ask).map(|view| {
                let view = view.map(Box::new);
                (Reply::Scene(SceneReply::Line(view)), Payload::None)
            }),
            SceneRequest::Losses { rtl } => self
                .document
                .scene_losses(rtl)
                .map(|losses| (Reply::Scene(SceneReply::Losses(losses)), Payload::None)),
            SceneRequest::Face(_) | SceneRequest::BoldFace(_) => {
                let (family, weight) = match scene {
                    SceneRequest::BoldFace(family) => (family, 700),
                    SceneRequest::Face(family) => (family, 400),
                    _ => return Err(WebErrorCode::BadFrame),
                };
                let face = self
                    .fonts
                    .faces()
                    .find(|face| face.family == family && face.weight == weight && !face.italic)
                    .ok_or(WebErrorCode::Unsupported)?;
                let bytes = face.data().to_vec();
                let len = u32::try_from(bytes.len()).map_err(|_| WebErrorCode::Limit)?;
                Ok((Reply::Bytes { len }, Payload::Bytes(bytes)))
            }
            SceneRequest::HitTest {
                page_or_slide,
                point,
            } => self
                .document
                .scene_hit_test(page_or_slide, point)
                .map(|hit| (Reply::Scene(SceneReply::Hit(hit)), Payload::None)),
            SceneRequest::RenderSlide {
                slide,
                long_edge,
                thumbnail,
            } => {
                if !self.fonts.has(PackId::Base) {
                    return Ok((Reply::NeedPack(PackId::Base), Payload::None));
                }
                if self.leases.len() >= usize::from(self.limits.frame_credits) {
                    return Err(WebErrorCode::Conflict);
                }
                let surface = self.document.scene_render_slide(
                    slide,
                    long_edge,
                    thumbnail,
                    &self.limits,
                    &self.fonts,
                )?;
                let len = pixels::checked_len(surface.w, surface.h, self.limits.max_surface_px)?;
                if self.live_frame_bytes() + len > self.limits.max_frame_cache_bytes {
                    return Err(WebErrorCode::Conflict);
                }
                let Surface { w, h, partial, .. } = surface;
                let rgba = pixels::into_straight_rgba8(surface, self.limits.max_surface_px)?;
                let lease = self.next_lease;
                self.next_lease = self.next_lease.wrapping_add(1).max(1);
                self.leases.push((lease, rgba.len()));
                let mode = self
                    .link
                    .as_ref()
                    .map_or(PixelMode::StraightRgba8, |link| link.pixel);
                let frame = FrameMeta {
                    lease,
                    x: 0,
                    y: 0,
                    w,
                    h,
                    stride: w * 4,
                    partial,
                    mode,
                };
                tracing::info!(
                    name: "render.frame",
                    engine = self.engine.as_str(),
                    generation = head.generation,
                    mode = mode.as_str(),
                    byte_len = rgba.len() as u64,
                    duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
                    outcome = "ok",
                    "slide frame rendered"
                );
                let payload = match mode {
                    PixelMode::Bitmap => Payload::Pixels { rgba, w, h },
                    PixelMode::StraightRgba8 => Payload::Bytes(rgba),
                };
                Ok((Reply::Frame(frame), payload))
            }
            SceneRequest::RenderPage {
                page,
                x,
                y,
                w,
                h,
                scale,
                font_epoch,
                trial,
            } => {
                if trial.is_some() && head.rev != self.rev {
                    return Err(WebErrorCode::Conflict);
                }
                let view = Viewport {
                    x,
                    y,
                    w,
                    h,
                    scale,
                    font_epoch,
                };
                self.page_frame(head, started, view, |document, limits, fonts| {
                    document.scene_render_page(page, view, trial.as_deref(), limits, fonts)
                })
            }
            SceneRequest::RenderTile {
                page,
                view,
                picture,
            } => self.page_frame(head, started, view, |document, limits, fonts| {
                document.scene_render_tile(page, view, picture, limits, fonts)
            }),
            SceneRequest::Redraw(ask) => {
                if ask.trial.is_some() && head.rev != self.rev {
                    return Err(WebErrorCode::Conflict);
                }
                // It is not known yet how large the frame gets.
                self.has_room_for(self.limits.max_surface_px as usize * 4)?;
                let redrawn = self
                    .document
                    .scene_redraw(&ask, &self.limits, &self.fonts)?;
                let (redrawn, payload) = match redrawn {
                    None => (None, Payload::None),
                    Some((areas, None)) => (Some(Redrawn { frame: None, areas }), Payload::None),
                    Some((areas, Some(surface))) => {
                        let (frame, payload) = self.lease_frame(head, started, (0, 0), surface)?;
                        let frame = Some(frame);
                        (Some(Redrawn { frame, areas }), payload)
                    }
                };
                Ok((Reply::Scene(SceneReply::Redrawn(redrawn)), payload))
            }
        }
    }

    /// A picture of a diagram page or of a part of it, and its lease.
    fn page_frame(
        &mut self,
        head: &EnvelopeHead,
        started: u64,
        view: Viewport,
        render: impl FnOnce(&mut E, &Limits, &FontStore) -> Result<Surface, WebErrorCode>,
    ) -> Result<(Reply, Payload), WebErrorCode> {
        let Viewport { x, y, w, h, .. } = view;
        if !self.fonts.has(PackId::Base) {
            return Ok((Reply::NeedPack(PackId::Base), Payload::None));
        }
        let len = pixels::checked_len(w, h, self.limits.max_surface_px)?;
        self.has_room_for(len)?;
        let surface = render(&mut self.document, &self.limits, &self.fonts)?;
        if surface.w != w || surface.h != h {
            return Err(WebErrorCode::BadFrame);
        }
        let (frame, payload) = self.lease_frame(head, started, (x, y), surface)?;
        Ok((Reply::Frame(frame), payload))
    }

    /// The shell may hold one more frame, of `len` bytes.
    fn has_room_for(&self, len: usize) -> Result<(), WebErrorCode> {
        let full = self.leases.len() >= usize::from(self.limits.frame_credits)
            || self.live_frame_bytes() + len > self.limits.max_frame_cache_bytes;
        if full {
            Err(WebErrorCode::Conflict)
        } else {
            Ok(())
        }
    }

    fn lease_frame(
        &mut self,
        head: &EnvelopeHead,
        started: u64,
        (x, y): (i32, i32),
        surface: Surface,
    ) -> Result<(FrameMeta, Payload), WebErrorCode> {
        let Surface { w, h, partial, .. } = surface;
        let rgba = pixels::into_straight_rgba8(surface, self.limits.max_surface_px)?;
        let lease = self.next_lease;
        self.next_lease = self.next_lease.wrapping_add(1).max(1);
        self.leases.push((lease, rgba.len()));
        let mode = self
            .link
            .as_ref()
            .map_or(PixelMode::StraightRgba8, |link| link.pixel);
        let frame = FrameMeta {
            lease,
            x,
            y,
            w,
            h,
            stride: w * 4,
            partial,
            mode,
        };
        tracing::info!(
            name: "render.frame",
            engine = self.engine.as_str(),
            generation = head.generation,
            mode = mode.as_str(),
            byte_len = rgba.len() as u64,
            duration_bucket = duration_bucket((self.clock)().saturating_sub(started)),
            outcome = "ok",
            "diagram page rendered"
        );
        let payload = match mode {
            PixelMode::Bitmap => Payload::Pixels { rgba, w, h },
            PixelMode::StraightRgba8 => Payload::Bytes(rgba),
        };
        Ok((frame, payload))
    }

    /// A live bitmap transfer failed in this realm. Switch the session to the copied
    /// straight RGBA8 path and resend the same frame under the same lease.
    pub fn downgrade(&mut self, out: Outbound) -> Outbound {
        let Payload::Pixels { rgba, .. } = out.payload else {
            return out;
        };
        if let Some(link) = self.link.as_mut() {
            link.pixel = PixelMode::StraightRgba8;
        }
        self.bitmap_capable = false;
        match Envelope::<Reply>::decode(&out.header) {
            Ok(mut envelope) => {
                if let Reply::Frame(frame) = &mut envelope.body {
                    frame.mode = PixelMode::StraightRgba8;
                }
                Outbound {
                    header: envelope.encode().unwrap_or(out.header),
                    payload: Payload::Bytes(rgba),
                }
            }
            Err(_) => Outbound {
                header: out.header,
                payload: Payload::Bytes(rgba),
            },
        }
    }
}

/// Keep a patch inside the per-patch bounds, marking it partial when trimmed.
fn bounded(mut patch: Patch) -> Patch {
    use maktab_protocol::web::patch::{MAX_NODE_TEXT_BYTES, MAX_PATCH_NODES};
    if patch.upserts.len() > MAX_PATCH_NODES {
        patch.upserts.truncate(MAX_PATCH_NODES);
        patch.status = PatchStatus::Partial;
    }
    if patch.removed.len() > MAX_PATCH_NODES {
        patch.removed.truncate(MAX_PATCH_NODES);
        patch.status = PatchStatus::Partial;
    }
    for node in &mut patch.upserts {
        if node.text.len() > MAX_NODE_TEXT_BYTES {
            let mut end = MAX_NODE_TEXT_BYTES;
            while !node.text.is_char_boundary(end) {
                end -= 1;
            }
            node.text.truncate(end);
            patch.status = PatchStatus::Partial;
        }
    }
    patch
}
