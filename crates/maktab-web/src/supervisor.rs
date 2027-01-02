//! Main-thread supervisor for one engine worker.
//!
//! It is a sans-I/O state machine: the host spawns and terminates workers, posts the
//! headers it is handed, arms the watchdogs it is asked for and reports what came back.
//! That keeps every ordering, restart and replay rule testable without a browser.
//!
//! The supervisor owns the immutable original and the journal of acknowledged
//! operations. A worker that traps, stops answering or breaks the protocol is
//! terminated, its generation is invalidated and a fresh one is started at most once
//! per fault episode. Only a user edit acknowledged by the recovered worker ends an
//! episode: a painted frame does not, because a worker that traps on its second tile
//! would otherwise restart forever. Automatic restarts are also capped between
//! explicit starts and retries. The new worker reopens the original and replays the
//! journal, and the replay must reproduce every acknowledged revision and fingerprint.

use crate::compositor::{
    plan_grid, plan_tiles, FrameLedger, FRAME_CREDITS, MAX_FRAME_CACHE_BYTES, MAX_SURFACE_PX,
};
use crate::recovery::{recovery_for_worker, DocSource, Entry, Journal};
use crate::small::SmallMap;
use maktab_protocol::web::frame::{
    check_attachment, engine_release, paragraphs_tag, release_tag, Attachment, Caps, CaretAsk,
    CaretRequest, CaretView, Command, CommandFamily, DocEdit, Envelope, FrameMeta, Meta, Op, Reply,
    Request, SpanChange, TextEdit, Typed, Viewport, Window, MAX_COMMAND_TEXT_BYTES,
    PROTOCOL_VERSION, WEB_RELEASE,
};
use maktab_protocol::web::line::{LineAsk, LineView};
use maktab_protocol::web::pack::{FaceFamily, PackId, PackRef};
use maktab_protocol::web::patch::{Patch, PatchStatus, MAX_PATCH_NODES};
use maktab_protocol::web::pdf::{
    PageSlotId, PageSummary, PdfDocumentSummary, PdfReply, PdfRequest, PdfSearchQuery,
    PdfSearchResults, PdfTileRequest, RegionPx, TileKey, UnlockInput,
};
use maktab_protocol::web::scene::{
    DeckSummary, DiagramSummary, Redraw, Redrawn, RedrawnArea, SceneOp, ScenePoint, SceneReply,
    SceneRequest, SceneTarget, SceneTrial, SlideDetail, TextStyle,
};
use maktab_protocol::web::sheet::{
    CellDetail, CellRef, ColId, GridEdge, GridEdit, GridHit, GridNavDirection, GridPatch,
    GridViewport, RowId, SheetId, SheetRange, SheetReply, SheetRequest, WorkbookSummary,
};
use maktab_protocol::web::studio::{StudioAsk, StudioView, MAX_RECIPIENT_BYTES};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_protocol::{OperationId, RequestId};
use maktab_telemetry::LocalWebContext;
use std::collections::VecDeque;
use std::rc::Rc;
use uuid::Uuid;

/// A worker must report `booted` and answer `Hello` within this time.
pub const BOOT_WATCHDOG_MS: u32 = 15_000;
/// Opening, installing a pack and exporting may take this long.
pub const OPEN_WATCHDOG_MS: u32 = 30_000;
/// An edit, a replayed edit or one tile may take this long.
pub const EDIT_WATCHDOG_MS: u32 = 5_000;
/// What a long text adds to that for each kilobyte, for itself and what waits behind it, and
/// the most it adds: a worker that is dead is still found.
pub const EDIT_WATCHDOG_MS_PER_KB: u32 = 100;
pub const MAX_EDIT_WATCHDOG_EXTRA_MS: u32 = 60_000;
/// Spreadsheet recalculation watchdog (strictly above the engine's 2s internal deadline).
pub const CALC_WATCHDOG_MS: u32 = 10_000;
/// Edits waiting behind the one in flight.
pub const MAX_QUEUED_EDITS: usize = 64;
/// Edits of a document that are done one after the other without a page drawn between them,
/// while more wait. Drawing takes most of the time, and who types fast waits for the last one.
pub const MAX_UNDRAWN_EDITS: u32 = 16;
/// Automatic restarts between explicit starts and retries. A worker that keeps
/// failing after this many recoveries stops and waits for the user.
pub const MAX_AUTO_RESTARTS: u8 = 2;

/// Maximum automatic retries when a PDF tile fails with transient `Conflict`.
const MAX_PDF_TILE_CONFLICT_RETRIES: u8 = 4;

/// How long a diagram or deck waits for its bold font before it opens in regular letters.
pub const BOLD_WAIT_MS: u32 = 5_000;

/// Watchdog key of the boot and handshake phase.
const BOOT_REQUEST: u32 = 0;
/// Watchdog key of the wait for the bold font.
const BOLD_REQUEST: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Idle,
    Booting,
    Handshaking,
    Installing,
    Opening,
    Replaying,
    Ready,
    Failed,
}

/// Why a worker generation was invalidated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    WorkerError,
    MessageError,
    Bootstrap,
    Decode,
    Watchdog,
    Transfer,
}

impl Fault {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkerError => "worker_error",
            Self::MessageError => "message_error",
            Self::Bootstrap => "bootstrap",
            Self::Decode => "decode",
            Self::Watchdog => "watchdog",
            Self::Transfer => "transfer",
        }
    }
}

/// What the shell shows about the engine surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineStatus {
    Starting,
    LoadingFonts,
    Opening,
    Recovering,
    Ready,
    /// The Base pack could not be loaded or verified. The input is kept for a retry.
    FontsUnavailable,
    /// The worker is stopped. Retry and a local recovery copy are offered.
    Stopped(WebErrorCode),
}

impl EngineStatus {
    /// Stable value of the `data-engine-status` attribute.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::LoadingFonts => "loading-fonts",
            Self::Opening => "opening",
            Self::Recovering => "recovering",
            Self::Ready => "ready",
            Self::FontsUnavailable => "fonts-unavailable",
            Self::Stopped(_) => "stopped",
        }
    }

    /// The generation that owned the sheet's pending reads and moves is gone.
    pub const fn invalidates_sheet(self) -> bool {
        self.is_terminal() || matches!(self, Self::Recovering)
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::FontsUnavailable | Self::Stopped(_))
    }
}

/// The transferable that arrived with a reply header. The host keeps the value itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arrived {
    None,
    /// An `ArrayBuffer` of this many bytes.
    Bytes(u32),
    Bitmap,
    /// Anything else, including an oversized buffer.
    Other,
}

/// What a side panel asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StudioTopic {
    Merge,
    Recipients,
    Recipient(u32),
    Letters,
    Pivot,
    Designs,
    Layers(u32),
    Form,
    /// The text of a field, and which of the texts typed there it is.
    Check(u16, u32),
}

impl StudioTopic {
    pub const fn of(ask: &StudioAsk) -> Self {
        match ask {
            StudioAsk::Merge => Self::Merge,
            StudioAsk::Recipients { .. } => Self::Recipients,
            StudioAsk::Recipient { index, .. } => Self::Recipient(*index),
            StudioAsk::Letters { .. } => Self::Letters,
            StudioAsk::Pivot(_) => Self::Pivot,
            StudioAsk::Designs => Self::Designs,
            StudioAsk::Layers { page } => Self::Layers(*page),
            StudioAsk::Form => Self::Form,
            StudioAsk::Check { field, draft, .. } => Self::Check(*field, *draft),
        }
    }
}

/// One step for the host to perform.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostAction {
    /// Start a module worker from this pinned path for this generation.
    Spawn {
        generation: u32,
        path: String,
    },
    /// Terminate the worker of this generation and drop its handlers.
    Terminate {
        generation: u32,
    },
    /// Post one header, with a fresh transferred copy of the attachment if present.
    Post {
        generation: u32,
        header: Vec<u8>,
        attachment: Option<Rc<[u8]>>,
    },
    /// Call [`WorkerSupervisor::timed_out`] with these values after `ms`.
    Watch {
        generation: u32,
        request: u32,
        ms: u32,
    },
    /// Load a pinned pack and report it with `pack_loaded` or `pack_failed`.
    LoadPack(PackId),
    /// Draw the payload of the message being handled at this canvas offset.
    Draw {
        frame: FrameMeta,
        dx: i32,
        dy: i32,
    },
    /// Draw it at this offset of the sharp picture, which is as large as
    /// [`WorkerSupervisor::sharp`]. With the `last` part it is shown in place of what
    /// [`HostAction::Draw`] drew, until that draws again.
    DrawSharp {
        frame: FrameMeta,
        dx: i32,
        dy: i32,
        last: bool,
    },
    /// Put these areas of the payload in the sharp picture on screen. What
    /// [`HostAction::Draw`] drew is an old picture then.
    PatchSharp {
        frame: FrameMeta,
        areas: Vec<RedrawnArea>,
    },
    /// Close the payload of the message being handled without drawing it.
    Discard,
    /// Project a semantic patch into the DOM as text nodes.
    Patch(Patch),
    /// Where the caret and the selection are, for the question with this number.
    View {
        ask: u32,
        view: Box<CaretView>,
    },
    ViewFailed {
        ask: u32,
        code: WebErrorCode,
    },
    /// The payload of the message being handled is the selected text.
    Copied {
        ask: u32,
    },
    /// The payload of the message being handled is the exported file.
    Exported {
        format: LocalFormat,
        len: u32,
    },
    ExportFailed(WebErrorCode),
    /// An edit was refused and left the document unchanged.
    EditRejected(WebErrorCode),
    /// The edit that would have made revision `rev` changes nothing, so it was not made. The
    /// ones behind it go on, each with a number that is one less.
    EditUnchanged {
        rev: u32,
    },
    Status(EngineStatus),
    /// Wathaeq PDF document metadata, security report and slot summaries.
    PdfDocument(PdfDocumentSummary),
    /// A PDF inspect refresh failed without terminating the worker.
    PdfInspectFailed(WebErrorCode),
    /// On-demand metadata for a page beyond the initial summary window.
    PdfPageMeta {
        index: u32,
        page: PageSummary,
    },
    /// An on-demand `PageMeta` / `PageMetaBySlot` lookup failed.
    PdfPageMetaFailed(WebErrorCode),
    /// Wathaeq PDF bounded search results.
    PdfSearch(PdfSearchResults),
    /// Transient PDF password unlock failed without terminating the worker.
    PdfUnlockFailed(WebErrorCode),
    /// Draw one PDF tile frame and retain its pixels in the bounded 32 MiB LRU tile cache.
    DrawPdfTile {
        frame: FrameMeta,
        dx: i32,
        dy: i32,
        key: TileKey,
        region: RegionPx,
    },
    /// A delayed PDF tile from an older view or revision was closed and discarded.
    PdfTileDiscarded,
    /// Every part of the page in view has ended, and at least one could not be drawn.
    PdfPageFailed,
    /// Jadawel workbook metadata, sheet list and recalculation summary.
    SheetWorkbook(WorkbookSummary),
    /// Jadawel bounded virtual grid patch for the active viewport.
    SheetGrid(GridPatch),
    /// A new table is in the journal. Replay does not announce it again.
    SheetTableCreated,
    /// Jadawel viewport hit-test result for click `id`, or `None` if the worker could not say.
    SheetHit {
        id: u32,
        hit: Option<GridHit>,
    },
    /// Jadawel cell detail for formula bar hydration.
    SheetCell(CellDetail),
    SheetClipboard(u32, Option<String>),
    /// Jadawel whole-sheet data-edge navigation result (`Ctrl+Arrow` / `End+Arrow`).
    SheetEdge(GridEdge),
    /// The worker refused a jump, or the viewport that follows one (`jump == false`).
    SheetNavFailed {
        jump: bool,
        nav_epoch: u32,
        nav_seq: u64,
    },
    /// Replay after a Jadawel worker crash diverged from the acknowledged calculation outcome.
    SheetConflict,
    /// Rosoom diagram summary (pages, nodes, live connector points, partial/simplified flags).
    SceneDiagram(DiagramSummary),
    /// Shara2e7 deck summary (lightweight per-slide metadata, flattened/truncated flags).
    SceneDeck(DeckSummary),
    /// Per-slide full payload (untruncated notes and shapes up to 64 KiB each) and its revision.
    SceneSlideDetail {
        rev: u32,
        detail: SlideDetail,
    },
    /// Per-slide detail request failed (e.g., `Limit` without crashing or clipping).
    SceneSlideDetailFailed {
        slide: u64,
        code: WebErrorCode,
    },
    /// The summary the editing tools need did not arrive, for example because the
    /// document is too large for it. The document itself stays open.
    SceneInspectFailed(WebErrorCode),
    /// Scene hit-test target.
    SceneHit(Option<SceneTarget>),
    /// How the text the caret is in is drawn. `None`: there is no such text.
    SceneTextStyle(Option<TextStyle>),
    /// The handles of the selected connector at this revision, or that it is not there any
    /// more. `is_last`: nothing else was asked about it since.
    SceneLine {
        rev: u32,
        view: Option<Box<LineView>>,
        is_last: bool,
    },
    /// What the file would lose if it was saved in `format` now. See
    /// [`WorkerSupervisor::losses_when_idle`].
    SceneLosses {
        format: LocalFormat,
        losses: String,
    },
    /// The page on screen has everything that was typed before the caret left a text.
    SceneTextDrawn,
    /// The page on screen stays as it is, without what was typed: the worker has stopped, or it
    /// refuses the picture for good.
    SceneTextNotDrawn,
    /// The payload of the message being handled is the engine's font of this family.
    SceneFace(FaceFamily),
    /// The same, in bold.
    SceneBoldFace(FaceFamily),
    /// Rendered Shara2e7 slide or thumbnail frame (bounded within the shared 32 MiB lease cache).
    DrawSlideFrame {
        slide: u64,
        thumbnail: bool,
        frame: FrameMeta,
    },
    /// The slide on screen was drawn smaller than asked, as it was too much work, or the
    /// diagram on screen has fewer pixels than the screen. Call
    /// [`WorkerSupervisor::sharpen`] in `ms`, unless this is said again before that.
    Sharpen {
        ms: u32,
    },
    /// The answer for a side panel, at this revision.
    Studio {
        topic: StudioTopic,
        rev: u32,
        view: Box<StudioView>,
    },
    StudioFailed {
        topic: StudioTopic,
        code: WebErrorCode,
    },
    /// The payload of the message being handled is the file with all letters.
    StudioLetters {
        len: u32,
    },
    /// The worker refused a change of a side panel, and left the document as it was.
    StudioRefused(WebErrorCode),
    /// A change of a side panel was already there.
    StudioUnchanged,
}

/// The worker tries a slide in its full size again once nobody changed it for 5 seconds. Its
/// clock starts before the picture is here.
const SHARPEN_MS: u32 = 5_200;

/// A diagram that did not change for so long rests.
const REST_MS: u32 = 150;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pending {
    Hello,
    Install(PackId),
    Open,
    Replay(usize),
    Edit,
    Paint(Viewport),
    /// A part of the sharp picture with the number `of`.
    Sharp {
        tile: Viewport,
        of: u32,
    },
    /// The sharp picture on screen as this one, which is numbered as `of` says too.
    Redraw {
        picture: u32,
        of: u32,
    },
    Describe,
    Caret {
        ask: u32,
        /// It shows an unfinished word, so the page is drawn again.
        draft: bool,
    },
    Copy(u32),
    Export(LocalFormat),
    PdfInspect,
    PdfPageMeta(u32),
    PdfPageMetaBySlot(PageSlotId),
    PdfUnlock,
    PdfSearch,
    PdfTile {
        req: PdfTileRequest,
        retries: u8,
    },
    SheetInspect,
    SheetSync {
        nav_epoch: u32,
        nav_seq: u64,
    },
    SheetHit(u32),
    SheetCell,
    SheetClipboard(u32),
    SheetEdge {
        nav_epoch: u32,
        nav_seq: u64,
    },
    SceneInspect,
    SceneSlideDetail(u64),
    SceneHit,
    SceneText(Option<SceneTarget>),
    SceneLine(LineAsk),
    SceneFace(FaceFamily),
    SceneBoldFace(FaceFamily),
    SceneRenderSlide(SlideRender),
    /// Asked before the document is saved in this format, named in Arabic with `rtl`.
    SceneLosses {
        format: LocalFormat,
        rtl: bool,
    },
    Studio(StudioTopic),
}

/// A picture of a slide the worker is asked for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SlideRender {
    slide: u64,
    long_edge: u32,
    thumbnail: bool,
    /// It was refused or outdated before, and is asked for again.
    again: bool,
}

struct InFlight {
    op: Op,
    reserved: usize,
}

/// Text of a single-block document after every acknowledged text edit of `journal` is
/// applied to `base`, which is what the worker holds. `None` if an edit does not fit
/// the text it is applied to.
pub fn replay_text(base: &str, journal: &Journal) -> Option<String> {
    apply_text_ops(
        base.to_owned(),
        journal.entries().iter().map(|entry| &entry.op),
    )
}

/// Apply the text edits of `ops` to `text`, in order. `None` if an edit does not fit
/// the text it is applied to.
pub fn apply_text_ops<'a>(
    mut text: String,
    ops: impl IntoIterator<Item = &'a Op>,
) -> Option<String> {
    for op in ops {
        if let Command::Text(edit) | Command::Type(Typed { edit, .. }) = &op.command {
            let (start, end) = (edit.start as usize, edit.end as usize);
            if start > end
                || end > text.len()
                || !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
            {
                return None;
            }
            text.replace_range(start..end, &edit.text);
        }
    }
    Some(text)
}

/// Split one text edit into edits whose text fits `max` bytes each. The first one
/// replaces the original range and the rest insert right after it, so applying them in
/// order gives the same text. Cuts fall between grapheme clusters, so a letter is
/// never sent apart from its marks and every part is a whole edit on its own. A
/// single cluster longer than `max` is cut on a character boundary instead.
pub fn split_text_edit(edit: TextEdit, max: usize) -> Vec<TextEdit> {
    if edit.text.len() <= max || max < 4 {
        return vec![edit];
    }
    let mut parts = Vec::new();
    let mut rest = edit.text.as_str();
    let (mut start, mut end) = (edit.start, edit.end);
    while !rest.is_empty() {
        let limit = rest.len().min(max);
        let mut cut = if limit == rest.len() {
            limit
        } else {
            crate::graphemes::floor_boundary(rest, limit)
        };
        if cut == 0 {
            cut = limit;
            while !rest.is_char_boundary(cut) {
                cut -= 1;
            }
        }
        let (head, tail) = rest.split_at(cut);
        parts.push(TextEdit {
            block: edit.block,
            start,
            end,
            text: head.to_owned(),
        });
        start = start.saturating_add(cut as u32);
        end = start;
        rest = tail;
    }
    parts
}

pub struct WorkerSupervisor {
    engine: WebEngine,
    worker_path: String,
    packs: Vec<PackRef>,
    session: [u8; 16],
    generation: u32,
    next_request: u32,
    next_op: u64,
    stage: Stage,
    status: EngineStatus,
    source: Option<DocSource>,
    journal: Journal,
    ledger: FrameLedger,
    caps: Option<Caps>,
    /// The worker was asked whether it sets paragraphs.
    nosos_paragraphs_offered: bool,
    /// The last worker that was asked does not set paragraphs. Until another one says that it
    /// does, no edit that does is taken, also while a new worker starts.
    nosos_paragraphs_missing: bool,
    meta: Option<Meta>,
    rev: u32,
    fingerprint: [u8; 32],
    bitmap: bool,
    visible: bool,
    view: u32,
    viewport: Option<Viewport>,
    /// Diagram page the canvas shows.
    scene_page: u32,
    /// The text the caret is in, which the page is drawn without. A fresh worker is
    /// told again.
    scene_text: Option<SceneTarget>,
    /// The connector that has handles, and what is held of it. Every edit can change where
    /// they are.
    scene_line: Option<LineAsk>,
    /// The worker is still to be asked about it.
    line_due: bool,
    /// The caret moved to another text or out of all: the page still has to be drawn
    /// with this last edit in it, if one was waiting.
    text_left: Option<Option<[u8; 16]>>,
    /// Milliseconds more that every answer may take, for long texts that are not drawn yet.
    owed: u32,
    /// Kilobytes of the long texts this worker was given. An undo or redo can take each of
    /// them out or in again.
    long_texts: u32,
    /// The shell has the engine's fonts for the text being typed.
    has_faces: bool,
    /// Diagram page the worker has open. A fresh worker starts on the first one.
    worker_page: u32,
    font_epoch: u32,
    pending: SmallMap<u32, Pending>,
    sorter: VecDeque<u64>,
    /// Pictures of slides that did not come, to be asked for once the worker has room.
    late: VecDeque<SlideRender>,
    /// The slide last asked for in full size, and its longer side in pixels. It is what
    /// the canvas shows, and the only picture that is drawn there.
    shown_slide: Option<(u64, u32)>,
    /// The picture of it on screen is smaller than asked.
    is_soft: bool,
    /// The revision and the view that were asked for once more because of that.
    sharpened: Option<(u32, u32)>,
    in_flight: Option<InFlight>,
    /// Edits the worker refused, and the ones queued behind them, which were not sent.
    refused: Vec<Op>,
    queued: VecDeque<Op>,
    /// An acknowledged edit moved blocks, and the nodes after it are still to be
    /// described again. Kept until no edit is queued behind it.
    redescribe: bool,
    /// Saves that wait for edits on their way to the worker, or for the question about an
    /// earlier one, in the order they were asked for, one for each format. With a language
    /// a save first asks what the file would lose.
    export_waiting: VecDeque<(LocalFormat, Option<bool>)>,
    /// The shell was told what a file in this format would lose, and has not said yet
    /// whether to write it. Later saves come after it.
    asking: Option<LocalFormat>,
    /// The recipient list the worker has taken, and whether tabs part its columns. A fresh
    /// worker is given it again. It is never journaled or stored.
    recipients: Option<(bool, Rc<[u8]>)>,
    /// Lists on their way to the worker, which answers them in this order. Until it takes
    /// one, it goes on with the list it has.
    offered: VecDeque<(bool, Rc<[u8]>)>,
    /// Formats of the saves that ended in [`HostAction::ExportFailed`].
    failed_saves: Vec<LocalFormat>,
    drafts: Vec<Op>,
    tiles: VecDeque<Viewport>,
    /// A diagram that rests is drawn like this too, where the screen has more pixels than
    /// `viewport`.
    sharp: Option<Viewport>,
    /// Counts what was in it, as the same can come back while a part is on its way.
    sharp_count: u32,
    /// What is still to be asked for of it. One part is asked for at a time.
    sharp_tiles: VecDeque<Viewport>,
    sharp_asked: bool,
    /// The number of the last sharp picture that was asked for.
    pictures: u32,
    /// The one on screen, in which only what changes is drawn.
    sharp_shown: Option<u32>,
    /// What changed since the last [`HostAction::Draw`] is in the sharp picture only.
    usual_is_old: bool,
    /// The shell could not draw a part of one, for once.
    sharp_failed: bool,
    /// The worker failed on one, or the shell did so twice. This document gets no more of
    /// them, as it can do without.
    no_sharp: bool,
    painting: bool,
    /// The diagram is drawn as this drag would leave it. The document knows nothing of it.
    trial: Option<SceneTrial>,
    /// A picture of this drag was refused, and is asked for once more.
    trial_again: bool,
    /// A drag has ended while its edit was on the way. What was drawn last stays until
    /// the document has the edit, or the shape would jump back for a moment.
    landing: bool,
    /// An edit changed the sheet, and what the page asks about it is not answered yet. A
    /// picture asked for before that would be thrown away.
    sheet_behind: bool,
    paint_dirty: bool,
    /// Edits done since the last page that was asked for.
    undrawn: u32,
    /// The page shows an unfinished word of an input method.
    drafted: bool,
    pdf_tiles: VecDeque<(PdfTileRequest, u8)>,
    pdf_in_flight: usize,
    /// Parts of the page in view that have not ended yet, and whether one will not come.
    pdf_page_open: usize,
    pdf_page_lost: bool,
    recovering: bool,
    restarts_in_episode: u8,
    auto_restarts: u8,
    waiting_pack: Option<PackId>,
    /// The bold font could not be loaded. It is not asked for again: boxes that fit their
    /// text would get another size, and a replay would not end in the same document.
    regular_only: bool,
    /// The bold font this document was laid out with. A worker that takes over gets the
    /// same bytes, whatever the network and the storage of the browser do by then.
    bold: Option<Rc<[u8]>>,
}

/// Whether an edit sets paragraphs, which not every worker of this release knows.
fn sets_paragraphs(command: &Command) -> bool {
    match command {
        Command::Span(edit) => matches!(edit.change, SpanChange::Paragraph(_)),
        Command::Within(_, command) | Command::Over(_, command) => sets_paragraphs(command),
        _ => false,
    }
}

impl WorkerSupervisor {
    /// `worker_path` and `packs` come from the validated pinned manifest. `session` is
    /// a random nonce for this document session. `bitmap` is the shell realm's own
    /// probe result.
    pub fn new(
        engine: WebEngine,
        worker_path: String,
        packs: Vec<PackRef>,
        session: [u8; 16],
        bitmap: bool,
    ) -> Self {
        Self {
            engine,
            worker_path,
            packs,
            session,
            generation: 0,
            next_request: 0,
            next_op: 0,
            stage: Stage::Idle,
            status: EngineStatus::Starting,
            source: None,
            journal: Journal::default(),
            ledger: FrameLedger::default(),
            caps: None,
            nosos_paragraphs_offered: false,
            nosos_paragraphs_missing: false,
            meta: None,
            rev: 0,
            fingerprint: [0; 32],
            bitmap,
            visible: true,
            view: 0,
            viewport: None,
            scene_page: 0,
            scene_text: None,
            scene_line: None,
            line_due: false,
            text_left: None,
            owed: 0,
            long_texts: 0,
            has_faces: false,
            worker_page: 0,
            font_epoch: 0,
            pending: SmallMap::default(),
            sorter: VecDeque::new(),
            late: VecDeque::new(),
            shown_slide: None,
            is_soft: false,
            sharpened: None,
            in_flight: None,
            refused: Vec::new(),
            queued: VecDeque::new(),
            redescribe: false,
            export_waiting: VecDeque::new(),
            asking: None,
            recipients: None,
            offered: VecDeque::new(),
            failed_saves: Vec::new(),
            drafts: Vec::new(),
            tiles: VecDeque::new(),
            painting: false,
            sharp: None,
            sharp_count: 0,
            sharp_tiles: VecDeque::new(),
            sharp_asked: false,
            pictures: 0,
            sharp_shown: None,
            usual_is_old: false,
            sharp_failed: false,
            no_sharp: false,
            trial: None,
            trial_again: false,
            landing: false,
            sheet_behind: false,
            paint_dirty: false,
            undrawn: 0,
            drafted: false,
            pdf_tiles: VecDeque::new(),
            pdf_in_flight: 0,
            pdf_page_open: 0,
            pdf_page_lost: false,
            recovering: false,
            restarts_in_episode: 0,
            auto_restarts: 0,
            waiting_pack: None,
            regular_only: false,
            bold: None,
        }
    }

    /// Replace the journal, for tests that need a small capacity.
    pub fn with_journal(mut self, journal: Journal) -> Self {
        self.journal = journal;
        self
    }

    pub fn engine(&self) -> WebEngine {
        self.engine
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn status(&self) -> EngineStatus {
        self.status
    }

    /// Random nonce of this document session.
    pub fn session(&self) -> [u8; 16] {
        self.session
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn rev(&self) -> u32 {
        self.rev
    }

    /// Fingerprint of the last acknowledged state. Local only, never logged.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn meta(&self) -> Option<Meta> {
        self.meta
    }

    pub fn caps(&self) -> Option<Caps> {
        self.caps
    }

    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn ledger(&self) -> &FrameLedger {
        &self.ledger
    }

    /// Edits that were sent or queued when a worker was lost. They are never applied
    /// again without an explicit retry.
    pub fn drafts(&self) -> &[Op] {
        &self.drafts
    }

    pub fn outstanding(&self) -> usize {
        self.pending.len()
    }

    pub fn has_edit_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    fn context(&self, request: u32, op: Option<&[u8; 16]>) -> LocalWebContext {
        // Ephemeral correlation only: the random session nonce plus the request counter.
        let mut id = self.session;
        for (slot, byte) in id[12..].iter_mut().zip(request.to_be_bytes()) {
            *slot ^= byte;
        }
        LocalWebContext {
            request_id: RequestId(Uuid::from_bytes(id)),
            op_id: OperationId(op.map_or(Uuid::nil(), |op| Uuid::from_bytes(*op))),
        }
    }

    fn set_status(&mut self, out: &mut Vec<HostAction>, status: EngineStatus) {
        if self.status != status {
            self.status = status;
            out.push(HostAction::Status(status));
        }
    }

    fn send(
        &mut self,
        out: &mut Vec<HostAction>,
        body: Request,
        attachment: Option<Rc<[u8]>>,
        pending: Option<(Pending, u32)>,
    ) -> Result<u32, WebErrorCode> {
        let request = self
            .next_request
            .checked_add(1)
            .ok_or(WebErrorCode::Limit)?;
        let header = Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: self.generation,
            request,
            rev: self.rev,
            view: self.view,
            body,
        }
        .encode()?;
        self.next_request = request;
        out.push(HostAction::Post {
            generation: self.generation,
            header,
            attachment,
        });
        if let Some((pending, ms)) = pending {
            self.pending.insert(request, pending);
            // It waits for a part of a sharp picture first, which has its own time.
            let first = if self.sharp_asked {
                EDIT_WATCHDOG_MS
            } else {
                0
            };
            out.push(HostAction::Watch {
                generation: self.generation,
                request,
                ms: ms.saturating_add(self.owed).saturating_add(first),
            });
        }
        Ok(request)
    }

    /// This edit is sent next. The worker takes one request after the other, and lays the
    /// text out only when it is asked for a page or a caret.
    fn weigh(&mut self, op: &Op) {
        let kilobytes = u32::try_from(op.command.text_bytes() / 1024).unwrap_or(u32::MAX);
        self.long_texts = self.long_texts.saturating_add(kilobytes);
        let kilobytes = match op.command {
            Command::Doc(DocEdit::Undo | DocEdit::Redo) => self.long_texts,
            _ => kilobytes,
        };
        let more = kilobytes.saturating_mul(EDIT_WATCHDOG_MS_PER_KB);
        self.owed = self
            .owed
            .saturating_add(more)
            .min(MAX_EDIT_WATCHDOG_EXTRA_MS);
    }

    fn spawn(&mut self, out: &mut Vec<HostAction>) {
        self.owed = 0;
        self.long_texts = 0;
        self.generation = self.generation.wrapping_add(1).max(1);
        self.worker_page = 0;
        self.stage = Stage::Booting;
        self.pending.clear();
        self.offered.clear();
        self.sorter.clear();
        self.late.clear();
        self.is_soft = false;
        self.sharpened = None;
        self.sharp_tiles.clear();
        self.sharp_asked = false;
        self.sharp_shown = None;
        self.tiles.clear();
        self.painting = false;
        self.paint_dirty = false;
        self.undrawn = 0;
        self.drafted = false;
        self.sheet_behind = false;
        self.pdf_tiles.clear();
        self.pdf_in_flight = 0;
        self.pdf_page_open = 0;
        self.pdf_page_lost = false;
        self.caps = None;
        self.rev = 0;
        self.font_epoch = 0;
        self.waiting_pack = None;
        out.push(HostAction::Spawn {
            generation: self.generation,
            path: self.worker_path.clone(),
        });
        out.push(HostAction::Watch {
            generation: self.generation,
            request: BOOT_REQUEST,
            ms: BOOT_WATCHDOG_MS,
        });
        let status = if self.recovering {
            EngineStatus::Recovering
        } else {
            EngineStatus::Starting
        };
        self.set_status(out, status);
    }

    /// Open a document session. Any earlier session of this supervisor is dropped.
    pub fn start(&mut self, source: DocSource) -> Vec<HostAction> {
        let mut out = Vec::new();
        if !matches!(self.stage, Stage::Idle | Stage::Failed) {
            out.push(HostAction::Terminate {
                generation: self.generation,
            });
        }
        self.lose_sent_saves(&mut out, false);
        self.drop_waiting_export(&mut out, WebErrorCode::Cancelled);
        self.asking = None;
        self.recipients = None;
        self.source = Some(source);
        self.journal.clear();
        self.ledger.abandon();
        self.in_flight = None;
        self.queued.clear();
        self.redescribe = false;
        self.drafts.clear();
        self.shown_slide = None;
        // The first page drawn of a new document clears what an old one left.
        self.text_left = Some(None);
        self.usual_is_old = false;
        self.meta = None;
        self.fingerprint = [0; 32];
        self.recovering = false;
        self.sharp_failed = false;
        self.no_sharp = false;
        self.restarts_in_episode = 0;
        self.auto_restarts = 0;
        self.spawn(&mut out);
        out
    }

    /// The bootstrap module reported that the WASM instance is running.
    pub fn booted(&mut self, generation: u32) -> Vec<HostAction> {
        let mut out = Vec::new();
        if generation != self.generation || self.stage != Stage::Booting {
            return out;
        }
        self.stage = Stage::Handshaking;
        self.hello(&mut out, self.engine == WebEngine::Nosos);
        out
    }

    /// Greet the worker. `paragraphs` asks whether it sets paragraphs, which a worker of the
    /// same release may not know.
    fn hello(&mut self, out: &mut Vec<HostAction>, paragraphs: bool) {
        self.nosos_paragraphs_offered = paragraphs;
        let plain = engine_release(self.engine, release_tag(WEB_RELEASE));
        let hello = Request::Hello {
            engine: self.engine,
            release: if paragraphs {
                paragraphs_tag(plain)
            } else {
                plain
            },
            bitmap: self.bitmap,
        };
        // The boot watchdog keeps running until `Ready` arrives.
        if self.send(out, hello, None, None).is_ok() {
            self.pending.insert(self.next_request, Pending::Hello);
        }
    }

    /// Whether the worker sets paragraphs. Before the first one has answered that is supposed,
    /// and after one that does not it is not, until another one says that it does.
    pub fn sets_paragraphs(&self) -> bool {
        self.engine == WebEngine::Nosos && !self.nosos_paragraphs_missing
    }

    /// Paragraphs were set in this document, or wait to be. A worker that does not know of it
    /// cannot bring the document back.
    fn has_set_paragraphs(&self) -> bool {
        let done = self.journal.entries().iter().map(|entry| &entry.op);
        let wait = self.drafts.iter().chain(&self.queued);
        done.chain(wait).any(|op| sets_paragraphs(&op.command))
    }

    fn pack(&self, id: PackId) -> Option<PackRef> {
        self.packs.iter().copied().find(|pack| pack.id == id)
    }

    /// Verified compressed bytes of a pack this supervisor asked for.
    pub fn pack_loaded(&mut self, id: PackId, bytes: Rc<[u8]>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.waiting_pack != Some(id) {
            return out;
        }
        let Some(key) = self.pack(id) else {
            return out;
        };
        self.waiting_pack = None;
        if id == PackId::Weights {
            self.bold = Some(bytes.clone());
        }
        let sent = self.send(
            &mut out,
            Request::Install(key),
            Some(bytes),
            Some((Pending::Install(id), OPEN_WATCHDOG_MS)),
        );
        if sent.is_err() {
            self.stop(&mut out, EngineStatus::FontsUnavailable);
        }
        out
    }

    /// A pack could not be loaded. Without the Base pack nothing is laid out: the
    /// session stops with its input intact and a retry is offered.
    pub fn pack_failed(&mut self, id: PackId, _code: WebErrorCode) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.waiting_pack != Some(id) {
            return out;
        }
        self.waiting_pack = None;
        self.goes_on_without(&mut out, id);
        out
    }

    /// `id` is not to be had. Only the Base pack is needed to open a document.
    fn goes_on_without(&mut self, out: &mut Vec<HostAction>, id: PackId) {
        if id.required() {
            self.stop(out, EngineStatus::FontsUnavailable);
        } else if id == PackId::Weights && self.stage == Stage::Installing {
            if self.bold.is_some() && !self.journal.is_empty() {
                // The edits were made to a document with bold letters. Done again without
                // them, they would not end in what the user was shown.
                return self.stop(out, EngineStatus::FontsUnavailable);
            }
            self.bold = None;
            self.regular_only = true;
            self.open_document(out);
        }
    }

    /// Diagrams, slides and sheets are laid out with the bold font from the start.
    fn wants_bold(&self) -> bool {
        matches!(
            self.engine,
            WebEngine::Rosoom | WebEngine::Shara2e7 | WebEngine::Jadawel
        ) && !self.regular_only
            && self.pack(PackId::Weights).is_some()
    }

    fn want_pack(&mut self, out: &mut Vec<HostAction>, id: PackId) {
        if self.pack(id).is_none() {
            if id.required() {
                self.stop(out, EngineStatus::FontsUnavailable);
            }
            return;
        }
        self.waiting_pack = Some(id);
        if let Some(bytes) = self.bold.clone().filter(|_| id == PackId::Weights) {
            return out.extend(self.pack_loaded(id, bytes));
        }
        out.push(HostAction::LoadPack(id));
        if id == PackId::Weights {
            out.push(HostAction::Watch {
                generation: self.generation,
                request: BOLD_REQUEST,
                ms: BOLD_WAIT_MS,
            });
        }
        if id.required() && !self.recovering {
            self.set_status(out, EngineStatus::LoadingFonts);
        }
    }

    fn open_document(&mut self, out: &mut Vec<HostAction>) {
        let (body, attachment) = match &self.source {
            Some(DocSource::Blank { rtl }) => (Request::New { rtl: *rtl }, None),
            Some(DocSource::New { format, rtl }) => (
                Request::Create {
                    format: *format,
                    rtl: *rtl,
                },
                None,
            ),
            Some(DocSource::Bytes { format, bytes }) => match u32::try_from(bytes.len()) {
                Ok(len) => (
                    Request::Open {
                        format: *format,
                        len,
                    },
                    Some(bytes.clone()),
                ),
                Err(_) => return self.stop(out, EngineStatus::Stopped(WebErrorCode::Limit)),
            },
            None => return self.stop(out, EngineStatus::Stopped(WebErrorCode::Conflict)),
        };
        self.stage = Stage::Opening;
        if !self.recovering {
            self.set_status(out, EngineStatus::Opening);
        }
        if let Err(code) = self.send(
            out,
            body,
            attachment,
            Some((Pending::Open, OPEN_WATCHDOG_MS)),
        ) {
            self.stop(out, EngineStatus::Stopped(code));
        }
    }

    fn send_replay(&mut self, out: &mut Vec<HostAction>, index: usize) {
        let Some(op) = self.journal.entries().get(index).map(|e| e.op.clone()) else {
            return self.become_ready(out);
        };
        self.stage = Stage::Replaying;
        self.weigh(&op);
        let timeout = if matches!(op.command, Command::Grid(_) | Command::Studio(_)) {
            CALC_WATCHDOG_MS
        } else {
            EDIT_WATCHDOG_MS
        };
        let sent = self.send(
            out,
            Request::Apply(op),
            None,
            Some((Pending::Replay(index), timeout)),
        );
        if sent.is_err() {
            self.diverged(out);
        }
    }

    fn diverged(&mut self, out: &mut Vec<HostAction>) {
        {
            let _guard = self.context(self.next_request, None).span().entered();
            tracing::error!(
                name: "worker.replay",
                engine = self.engine.as_str(),
                generation = self.generation,
                replay_count = self.journal.len() as u64,
                outcome = "diverged",
                code = WebErrorCode::Conflict.as_str(),
                "replay did not reproduce the acknowledged state"
            );
        }
        // Never continue from a state that differs from what the user was shown.
        if self.engine == WebEngine::Jadawel {
            out.push(HostAction::SheetConflict);
        }
        self.stop(out, EngineStatus::Stopped(WebErrorCode::Conflict));
    }

    fn become_ready(&mut self, out: &mut Vec<HostAction>) {
        if self.recovering {
            let _guard = self.context(self.next_request, None).span().entered();
            tracing::info!(
                name: "worker.replay",
                engine = self.engine.as_str(),
                generation = self.generation,
                replay_count = self.journal.len() as u64,
                outcome = "recovered",
                "worker state replayed"
            );
        }
        self.stage = Stage::Ready;
        self.recovering = false;
        self.set_status(out, EngineStatus::Ready);
        self.describe(out);
        if self.engine == WebEngine::Wathaeq {
            let _ = self.send(
                out,
                Request::Pdf(PdfRequest::Inspect),
                None,
                Some((Pending::PdfInspect, OPEN_WATCHDOG_MS)),
            );
        } else if matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7) {
            let _ = self.send(
                out,
                Request::Scene(SceneRequest::Inspect),
                None,
                Some((Pending::SceneInspect, OPEN_WATCHDOG_MS)),
            );
        }
        if self.engine == WebEngine::Jadawel {
            let _ = self.send(
                out,
                Request::Sheet(SheetRequest::Inspect),
                None,
                Some((Pending::SheetInspect, OPEN_WATCHDOG_MS)),
            );
        }
        if self.scene_text.is_some() {
            self.ask_text_style(out);
        }
        if let Some(list) = self.recipients.clone() {
            self.send_recipients(out, list);
        }
        self.ask_line(out);
        self.schedule_paint(out);
        self.pump_edits(out);
        self.send_waiting_export(out);
    }

    /// Terminate the worker and wait for an explicit retry. The original, the journal
    /// and any pending drafts are kept.
    fn stop(&mut self, out: &mut Vec<HostAction>, status: EngineStatus) {
        if !matches!(self.stage, Stage::Idle | Stage::Failed) {
            out.push(HostAction::Terminate {
                generation: self.generation,
            });
        }
        self.invalidate(out, false);
        self.drafts.extend(self.queued.drain(..));
        self.drop_waiting_export(out, WebErrorCode::Trap);
        self.stage = Stage::Failed;
        self.recovering = false;
        self.text_is_not_drawn(out);
        self.set_status(out, status);
    }

    /// Forget everything tied to the current generation. In-flight and queued edits
    /// become pending drafts, because their acknowledgement can no longer arrive.
    /// Typing on a slide or diagram stays queued and is sent again by itself: each edit
    /// names the text it was made to, so it can only be applied where it belongs. With
    /// `resend` that is so for all of them.
    fn invalidate(&mut self, out: &mut Vec<HostAction>, resend: bool) {
        self.lose_sent_saves(out, resend);
        // A panel does not wait for answers that cannot come.
        out.extend(self.pending.values().filter_map(|pending| match pending {
            Pending::Studio(topic) => Some(HostAction::StudioFailed {
                topic: *topic,
                code: WebErrorCode::Trap,
            }),
            _ => None,
        }));
        self.pending.clear();
        self.offered.clear();
        if let Some(edit) = self.in_flight.take() {
            self.journal.release(edit.reserved);
            self.queued.push_front(edit.op);
        }
        // A move or table needs fresh confirmation in this generation.
        // Only acknowledged changes may be replayed, never a pending draft.
        let keep = |op: &Op| {
            !matches!(
                op.command,
                Command::Grid(GridEdit::MoveRange { .. } | GridEdit::CreateTable { .. })
            )
        };
        self.queued.retain(keep);
        self.drafts.retain(keep);
        let typed = |op: &Op| matches!(op.command, Command::SceneOp(SceneOp::Type(_)));
        if !resend && !self.queued.iter().all(typed) {
            // What a panel changed is offered again as a draft, like any other edit.
            let studio = |op: &Op| matches!(op.command, Command::Studio(_));
            if self.queued.iter().any(studio) {
                out.push(HostAction::StudioUnchanged);
            }
            self.drafts.extend(self.queued.drain(..));
        }
        self.ledger.abandon();
        self.sharp_tiles.clear();
        self.sharp_asked = false;
        self.sharp_shown = None;
        self.tiles.clear();
        self.painting = false;
        self.paint_dirty = false;
        self.undrawn = 0;
        self.drafted = false;
        self.trial = None;
        self.landing = false;
        self.sheet_behind = false;
        self.pdf_tiles.clear();
        self.pdf_in_flight = 0;
        self.pdf_page_open = 0;
        self.pdf_page_lost = false;
        self.waiting_pack = None;
    }

    /// The worker of `generation` trapped, failed to boot, stopped answering or broke
    /// the protocol.
    pub fn fault(&mut self, generation: u32, fault: Fault) -> Vec<HostAction> {
        let mut out = Vec::new();
        if generation != self.generation || matches!(self.stage, Stage::Idle | Stage::Failed) {
            return out;
        }
        self.fail(&mut out, fault);
        out
    }

    fn fail(&mut self, out: &mut Vec<HostAction>, fault: Fault) {
        // A picture that nobody asked for does not use up what the document has.
        let spare = std::mem::take(&mut self.sharp_asked);
        self.no_sharp |= spare;
        let counts = self.restarts_in_episode == 0 && self.auto_restarts < MAX_AUTO_RESTARTS;
        let restart = (spare || counts) && self.source.is_some();
        {
            let _guard = self.context(self.next_request, None).span().entered();
            tracing::error!(
                name: "worker.trap",
                engine = self.engine.as_str(),
                generation = self.generation,
                fault = fault.as_str(),
                outcome = if restart { "restarted" } else { "stopped" },
                code = WebErrorCode::Trap.as_str(),
                "worker generation invalidated"
            );
        }
        if !restart {
            let code = if fault == Fault::Watchdog {
                WebErrorCode::TimedOut
            } else {
                WebErrorCode::Trap
            };
            return self.stop(out, EngineStatus::Stopped(code));
        }
        out.push(HostAction::Terminate {
            generation: self.generation,
        });
        // The edits behind it had no part in that, and the worker did not come to them.
        self.invalidate(out, spare);
        if !spare {
            self.restarts_in_episode += 1;
            self.auto_restarts += 1;
        }
        self.recovering = true;
        self.spawn(out);
    }

    /// A watchdog armed by [`HostAction::Watch`] during `session` fired. Every opened
    /// document counts its generations and requests from the start again, so a timer
    /// left over from the previous document names the same numbers as a live request.
    pub fn timed_out(
        &mut self,
        session: [u8; 16],
        generation: u32,
        request: u32,
    ) -> Vec<HostAction> {
        let mut out = Vec::new();
        if session != self.session
            || generation != self.generation
            || matches!(self.stage, Stage::Idle | Stage::Failed)
        {
            return out;
        }
        if request == BOLD_REQUEST {
            // The download goes on. When it arrives, the next document is opened with it.
            return self.pack_failed(PackId::Weights, WebErrorCode::TimedOut);
        }
        let waiting = if request == BOOT_REQUEST {
            matches!(self.stage, Stage::Booting | Stage::Handshaking)
        } else {
            self.pending.contains_key(request)
        };
        if !waiting {
            return out;
        }
        if !self.visible {
            // A hidden tab is throttled by the browser. Keep waiting instead of
            // treating the pause as a dead worker.
            let ms = if request == BOOT_REQUEST {
                BOOT_WATCHDOG_MS
            } else {
                EDIT_WATCHDOG_MS.saturating_add(self.owed)
            };
            out.push(HostAction::Watch {
                generation,
                request,
                ms,
            });
            return out;
        }
        self.fail(&mut out, Fault::Watchdog);
        out
    }

    /// Restart explicitly after the automatic restart was used up or fonts failed.
    pub fn retry(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage != Stage::Failed || self.source.is_none() {
            return out;
        }
        // An explicit retry starts a new fault episode and a new restart budget.
        self.restarts_in_episode = 0;
        self.auto_restarts = 0;
        self.recovering = !self.journal.is_empty();
        self.spawn(&mut out);
        out
    }

    /// End the session and drop the original, the journal and every draft.
    pub fn close(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if !matches!(self.stage, Stage::Idle | Stage::Failed) {
            out.push(HostAction::Terminate {
                generation: self.generation,
            });
        }
        self.invalidate(&mut out, false);
        self.queued.clear();
        self.drop_waiting_export(&mut out, WebErrorCode::Cancelled);
        self.stage = Stage::Idle;
        self.source = None;
        self.recipients = None;
        self.journal.clear();
        self.drafts.clear();
        self.meta = None;
        self.viewport = None;
        self.shown_slide = None;
        self.recovering = false;
        self.status = EngineStatus::Starting;
        out
    }

    /// Local recovery copy: the original plus acknowledged and pending operations.
    /// It contains document content and is only ever offered as a local download.
    pub fn recovery_copy(&self) -> Option<Vec<u8>> {
        self.recovery_copy_with(None)
    }

    /// Recovery copy that also holds `unsent`: text the shell has but could not hand
    /// to the worker, as one last pending operation after the drafts. Without it a
    /// copy taken while edits are not syncing would silently miss what the user sees.
    pub fn recovery_copy_with(&self, unsent: Option<TextEdit>) -> Option<Vec<u8>> {
        let source = self.source.as_ref()?;
        let mut pending = self.drafts.clone();
        pending.extend(self.queued.iter().cloned());
        // The identifier the edit would get if it were sent next.
        pending.extend(unsent.map(|edit| Op {
            id: self.op_id(self.next_op + 1),
            command: Command::Text(edit),
        }));
        Some(recovery_for_worker(
            source,
            &self.journal,
            &pending,
            &self.worker_path,
        ))
    }

    fn op_id(&self, sequence: u64) -> [u8; 16] {
        let mut id = self.session;
        for (slot, byte) in id[..8].iter_mut().zip(sequence.to_be_bytes()) {
            *slot ^= byte;
        }
        // Keep generated identifiers apart from the session nonce itself.
        id[15] ^= 0xA5;
        id
    }

    fn next_op_id(&mut self) -> [u8; 16] {
        self.next_op += 1;
        self.op_id(self.next_op)
    }

    /// Queue one edit. Only one edit is outstanding at a time, and room in the journal
    /// is reserved before it is sent.
    pub fn edit(&mut self, command: Command) -> Result<Vec<HostAction>, WebErrorCode> {
        self.edit_all(vec![command])
    }

    /// Queue several edits that belong together, all or none. Each one is checked
    /// against every limit the worker enforces before anything is queued, so an edit
    /// the worker would refuse never leaves the shell.
    pub fn edit_all(&mut self, commands: Vec<Command>) -> Result<Vec<HostAction>, WebErrorCode> {
        let family = CommandFamily::of_engine(self.engine);
        let fits = |command: &Command| match command {
            Command::Studio(edit) => edit.engine() == self.engine,
            _ => command.family() == family,
        };
        if !commands.iter().all(fits)
            || (!self.sets_paragraphs() && commands.iter().any(sets_paragraphs))
        {
            return Err(WebErrorCode::Unsupported);
        }
        if !matches!(self.stage, Stage::Ready | Stage::Replaying | Stage::Opening)
            && !self.recovering
        {
            return Err(WebErrorCode::Conflict);
        }
        if self.meta.is_some_and(|meta| !meta.editable) {
            return Err(WebErrorCode::Permission);
        }
        // Pending drafts must be retried or discarded first, so edits keep their order.
        if !self.drafts.is_empty() {
            return Err(WebErrorCode::Conflict);
        }
        fn oversized(command: &Command) -> bool {
            match command {
                Command::Text(edit) | Command::Type(Typed { edit, .. }) => {
                    edit.text.len() > MAX_COMMAND_TEXT_BYTES
                }
                Command::Sheet(edit) => edit.input.len() > MAX_COMMAND_TEXT_BYTES,
                Command::Pdf(edit) => !edit.is_within_limits(),
                Command::Grid(edit) => !edit.is_within_limits(),
                Command::Studio(edit) => !edit.is_within_limits(),
                Command::SceneOp(op) => !op.is_within_limits(),
                Command::Scene(_) | Command::Doc(_) => false,
                Command::Span(edit) => {
                    matches!(&edit.change, SpanChange::Replace(text) | SpanChange::More(text) if text.len() > MAX_COMMAND_TEXT_BYTES)
                }
                Command::Within(_, command) | Command::Over(_, command) => oversized(command),
            }
        }
        if self.queued.len() + commands.len() > MAX_QUEUED_EDITS || commands.iter().any(oversized) {
            return Err(WebErrorCode::Limit);
        }
        let ops: Vec<Op> = commands
            .into_iter()
            .map(|command| Op {
                id: self.next_op_id(),
                command,
            })
            .collect();
        let wanted: usize = self.queued.iter().chain(&ops).map(Journal::cost).sum();
        if wanted > self.journal.remaining() {
            return Err(WebErrorCode::Limit);
        }
        self.queued.extend(ops);
        let mut out = Vec::new();
        self.pump_edits(&mut out);
        Ok(out)
    }

    fn request_scene_inspect(&mut self, out: &mut Vec<HostAction>) {
        if self.stage == Stage::Ready
            && matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7)
        {
            let _ = self.send(
                out,
                Request::Scene(SceneRequest::Inspect),
                None,
                Some((Pending::SceneInspect, EDIT_WATCHDOG_MS)),
            );
        }
    }

    fn pump_edits(&mut self, out: &mut Vec<HostAction>) {
        if self.stage != Stage::Ready || self.in_flight.is_some() {
            return;
        }
        let Some(op) = self.queued.pop_front() else {
            return;
        };
        let reserved = match self.journal.reserve(&op) {
            Ok(reserved) => reserved,
            Err(code) => {
                self.refused.push(op);
                self.refused.extend(self.queued.drain(..));
                out.push(HostAction::EditRejected(code));
                self.request_scene_inspect(out);
                return self.drop_waiting_export(out, code);
            }
        };
        self.weigh(&op);
        let timeout = if matches!(op.command, Command::Grid(_) | Command::Studio(_)) {
            CALC_WATCHDOG_MS
        } else {
            EDIT_WATCHDOG_MS
        };
        let sent = self.send(
            out,
            Request::Apply(op.clone()),
            None,
            Some((Pending::Edit, timeout)),
        );
        match sent {
            Ok(_) => self.in_flight = Some(InFlight { op, reserved }),
            Err(code) => {
                self.journal.release(reserved);
                self.refused.push(op);
                self.refused.extend(self.queued.drain(..));
                out.push(HostAction::EditRejected(code));
                self.request_scene_inspect(out);
                self.drop_waiting_export(out, code);
            }
        }
    }

    /// Send the pending drafts again, in order, after an explicit choice. While the new
    /// worker still starts they wait for it: the choice is offered from the fault on.
    pub fn retry_drafts(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if !matches!(self.stage, Stage::Idle | Stage::Failed) {
            self.queued.extend(self.drafts.drain(..));
            self.pump_edits(&mut out);
        }
        out
    }

    pub fn discard_drafts(&mut self) {
        self.drafts.clear();
    }

    /// Take the edits that were refused, or not sent because one before them was.
    pub fn take_refused(&mut self) -> Vec<Op> {
        std::mem::take(&mut self.refused)
    }

    /// Whether [`Self::edit`] would take one more edit now.
    pub fn accepts_edits(&self) -> bool {
        (matches!(self.stage, Stage::Ready | Stage::Replaying | Stage::Opening) || self.recovering)
            && self.meta.is_none_or(|meta| meta.editable)
            && self.drafts.is_empty()
            && self.queued.len() < MAX_QUEUED_EDITS
    }

    /// How many more edits can be queued now.
    pub fn edit_room(&self) -> usize {
        MAX_QUEUED_EDITS.saturating_sub(self.queued.len())
    }

    /// No edit is in flight or queued. Pending drafts may still exist.
    pub fn is_idle(&self) -> bool {
        self.in_flight.is_none() && self.queued.is_empty()
    }

    /// A frame is on its way, or the one on screen is not the newest any more.
    pub fn is_painting(&self) -> bool {
        self.painting || self.paint_dirty || !self.tiles.is_empty()
    }

    /// No edit is in flight, queued or waiting as a draft.
    pub fn is_settled(&self) -> bool {
        self.is_idle() && self.drafts.is_empty()
    }

    /// The viewport last measured, which is the size of a canvas drawn with `Draw`.
    pub fn viewport(&self) -> Option<Viewport> {
        self.viewport
    }

    /// How large and where the sharp picture of a diagram is, if there is to be one.
    pub fn sharp(&self) -> Option<Viewport> {
        self.sharp
    }

    /// Whether only the sharp picture shows the diagram as it is.
    pub fn usual_is_old(&self) -> bool {
        self.usual_is_old
    }

    /// The sharp picture has another place or is gone, and nothing draws the usual one.
    fn is_behind(&self) -> bool {
        self.usual_is_old && self.sharp_shown.is_none()
    }

    /// Draw a diagram that rests like this too, or only as [`Self::set_viewport`] says, which
    /// is to be called next.
    pub fn set_sharp(&mut self, sharp: Option<Viewport>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.sharp != sharp {
            self.sharp = sharp;
            self.sharp_shown = None;
            self.sharp_count = self.sharp_count.wrapping_add(1);
            self.rests(&mut out);
        }
        out
    }

    /// The shell gave back the canvas of the sharp picture, or `failed` to draw a part of it.
    /// It is drawn anew when the diagram rests after its next picture, but not time and again
    /// for nothing.
    pub fn drop_sharp(&mut self, failed: bool) -> Vec<HostAction> {
        let mut out = Vec::new();
        self.no_sharp |= failed && std::mem::replace(&mut self.sharp_failed, true);
        self.sharp_tiles.clear();
        self.sharp_count = self.sharp_count.wrapping_add(1);
        self.sharp_shown = None;
        if self.usual_is_old {
            self.schedule_paint(&mut out);
        }
        out
    }

    /// The diagram on screen may stay as it is for a while.
    fn rests(&self, out: &mut Vec<HostAction>) {
        let wanted = self.sharp.is_some() && self.sharp_shown.is_none() && !self.no_sharp;
        if self.engine == WebEngine::Rosoom && wanted {
            out.push(HostAction::Sharpen { ms: REST_MS });
        }
    }

    /// Nothing changes the diagram, and what is on screen shows it as it is.
    fn is_at_rest(&self) -> bool {
        self.stage == Stage::Ready
            && self.visible
            && self.is_idle()
            && self.trial.is_none()
            && !self.is_painting()
    }

    fn next_sharp(&mut self, out: &mut Vec<HostAction>) {
        let Some(tile) = self.sharp_tiles.pop_front() else {
            return;
        };
        let view = Viewport {
            font_epoch: self.font_epoch,
            ..tile
        };
        let request = SceneRequest::RenderTile {
            page: self.scene_page,
            view,
            picture: self.pictures,
        };
        let sharp = Pending::Sharp {
            tile,
            of: self.sharp_count,
        };
        let sent = self.send(
            out,
            Request::Scene(request),
            None,
            Some((sharp, EDIT_WATCHDOG_MS)),
        );
        self.sharp_asked = sent.is_ok();
    }

    /// The sharp picture stays on screen, and gets what is not the same in it any more.
    fn redraw(&mut self, out: &mut Vec<HostAction>, base: u32, view: Viewport) {
        self.pictures = self.pictures.wrapping_add(1);
        let request = SceneRequest::Redraw(Box::new(Redraw {
            page: self.scene_page,
            view: Viewport {
                font_epoch: self.font_epoch,
                ..view
            },
            base,
            picture: self.pictures,
            trial: self.trial.clone().map(Box::new),
        }));
        let redraw = Pending::Redraw {
            picture: self.pictures,
            of: self.sharp_count,
        };
        let sent = self.send(
            out,
            Request::Scene(request),
            None,
            Some((redraw, EDIT_WATCHDOG_MS)),
        );
        self.painting = sent.is_ok();
        self.sharp_asked = sent.is_ok();
    }

    /// What changed in the sharp picture, or `None` when all of it is drawn again: the usual
    /// picture first, and a sharp one when the diagram rests.
    fn on_redrawn(
        &mut self,
        out: &mut Vec<HostAction>,
        redrawn: Option<Redrawn>,
        picture: u32,
        asked: (u32, u32, u32),
    ) {
        self.painting = false;
        self.sharp_asked = false;
        let Some(Redrawn { frame, areas }) = redrawn else {
            self.sharp_shown = None;
            return self.schedule_paint(out);
        };
        let size = self.sharp.map_or((0, 0), |sharp| (sharp.w, sharp.h));
        let same = asked.2 == self.sharp_count;
        let fits = |frame: &FrameMeta| {
            let of = (frame.w, frame.h);
            !same || areas.iter().all(|area| area.fits(size, of))
        };
        if let Some(frame) = &frame {
            if !fits(frame) || self.ledger.admit(frame).is_err() {
                out.push(HostAction::Discard);
                return self.fail(out, Fault::Transfer);
            }
        }
        // As for the usual picture: a drag is always ahead of it.
        let ahead = !self.paint_dirty || self.trial.is_some() || self.landing;
        let current =
            self.sharp_shown.is_some() && asked == (self.rev, self.view, self.sharp_count) && ahead;
        if current {
            // Before the shell draws it, as it may say that it could not.
            self.sharp_shown = Some(picture);
        }
        if let Some(frame) = frame {
            self.usual_is_old |= current;
            out.push(if current {
                HostAction::PatchSharp { frame, areas }
            } else {
                HostAction::Discard
            });
            if self.ledger.settle(frame.lease, current) {
                let _ = self.send(out, Request::Release(frame.lease), None, None);
            }
        }
        if !current || self.paint_dirty {
            self.schedule_paint(out);
        } else {
            self.text_is_drawn(out);
        }
    }

    /// The visible viewport changed. Requests for older views are collapsed.
    /// Wathaeq renders strictly via bounded `PdfRequest::RenderTile` and ignores full-view paint.
    pub fn set_viewport(&mut self, viewport: Viewport) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.engine == WebEngine::Wathaeq {
            return out;
        }
        if self.viewport != Some(viewport) || self.is_behind() {
            self.viewport = Some(viewport);
            // A slide has its own size, and the page scales it to the room there is.
            if self.shown_slide.is_none() {
                self.view = self.view.wrapping_add(1);
                self.schedule_paint(&mut out);
            }
        }
        out
    }

    /// Show diagram page `page` on the canvas.
    pub fn set_scene_page(&mut self, page: u32) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.scene_page != page {
            self.scene_page = page;
            self.view = self.view.wrapping_add(1);
            self.schedule_paint(&mut out);
        }
        out
    }

    /// Show diagram page `page` in `viewport`, updating both before scheduling paint so a
    /// page switch with a pan/zoom reset triggers a single render instead of rendering at
    /// the old viewport and discarding it.
    pub fn set_scene_view(&mut self, page: u32, viewport: Viewport) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.engine == WebEngine::Wathaeq {
            return out;
        }
        let page_changed = self.scene_page != page;
        let view_changed = self.viewport != Some(viewport) || self.is_behind();
        if page_changed || view_changed {
            self.scene_page = page;
            self.viewport = Some(viewport);
            self.view = self.view.wrapping_add(1);
            self.schedule_paint(&mut out);
        }
        out
    }

    /// Every scene edit of this session in order: acknowledged, on their way, queued
    /// and kept as drafts after a lost worker.
    pub fn scene_ops(&self) -> Vec<SceneOp> {
        self.journal
            .entries()
            .iter()
            .map(|entry| &entry.op)
            .chain(self.in_flight.as_ref().map(|edit| &edit.op))
            .chain(&self.queued)
            .chain(&self.drafts)
            .filter_map(|op| match &op.command {
                Command::SceneOp(op) => Some(op.clone()),
                _ => None,
            })
            .collect()
    }

    /// Page visibility changed. A hidden tab paints nothing and trips no watchdog.
    pub fn set_visible(&mut self, visible: bool) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.visible != visible {
            self.visible = visible;
            if visible {
                self.schedule_paint(&mut out);
                self.advance_sorter(&mut out);
                if self.engine == WebEngine::Wathaeq {
                    self.pump_pdf_tiles(&mut out);
                }
            }
        }
        out
    }

    /// More edits are already in flight or waiting behind this one, so skip the intermediate
    /// full-page paint until the typing burst catches up (capped by `MAX_UNDRAWN_EDITS`).
    fn hurries(&self) -> bool {
        matches!(
            self.engine,
            WebEngine::Nosos | WebEngine::Rosoom | WebEngine::Shara2e7
        ) && (self.in_flight.is_some() || !self.queued.is_empty())
            && self.undrawn < MAX_UNDRAWN_EDITS
    }

    fn schedule_paint(&mut self, out: &mut Vec<HostAction>) {
        if self.stage != Stage::Ready || !self.visible || self.engine == WebEngine::Wathaeq {
            return;
        }
        let sheet_changes =
            self.engine == WebEngine::Jadawel && (self.sheet_behind || !self.is_idle());
        // A drag starts from what the edits before it leave, and lands with its own.
        let lands = (self.landing || self.trial.is_some()) && !self.is_idle();
        if self.painting || sheet_changes || lands {
            self.paint_dirty = true;
            return;
        }
        self.landing = false;
        if let Some((slide, long_edge)) = self.shown_slide {
            let render = SlideRender {
                slide,
                long_edge,
                thumbnail: false,
                again: false,
            };
            return self.render_slide(out, render);
        }
        let Some(viewport) = self.viewport else {
            return;
        };
        self.paint_dirty = false;
        if let (Some(base), Some(sharp)) = (self.sharp_shown, self.sharp) {
            // Another page has nothing in common with it.
            if self.scene_page == self.worker_page {
                return self.redraw(out, base, sharp);
            }
        }
        let cap = self.caps.map_or(MAX_SURFACE_PX, |caps| {
            caps.max_surface_px.min(MAX_SURFACE_PX)
        });
        let view = Viewport {
            font_epoch: self.font_epoch,
            ..viewport
        };
        self.tiles = plan_tiles(view, cap).into();
        self.next_tile(out);
    }

    /// The worker answered something about the sheet, a view of it or something else. With
    /// the view the edits before it get their one picture. A newer view that is asked for
    /// already does not hold it up, or an arrow key that is held down would.
    fn sheet_answered(&mut self, out: &mut Vec<HostAction>, view: bool) {
        let open = |p: &Pending| match p {
            Pending::SheetInspect => true,
            Pending::SheetSync { .. } => !view,
            _ => false,
        };
        if self.sheet_behind && self.is_idle() && !self.pending.values().any(open) {
            self.sheet_behind = false;
            if self.paint_dirty {
                self.schedule_paint(out);
            }
        }
    }

    fn next_tile(&mut self, out: &mut Vec<HostAction>) {
        let Some(tile) = self.tiles.pop_front() else {
            return;
        };
        // A paint draws the page the worker has open. Another diagram page is opened
        // and drawn by asking for it by number.
        let turn = self.engine == WebEngine::Rosoom && self.scene_page != self.worker_page;
        let trial = self.trial.clone().map(Box::new);
        // Trying something opens no page.
        let opens = turn && trial.is_none();
        let body = if turn || trial.is_some() {
            Request::Scene(SceneRequest::RenderPage {
                page: self.scene_page,
                x: tile.x,
                y: tile.y,
                w: tile.w,
                h: tile.h,
                scale: tile.scale,
                font_epoch: tile.font_epoch,
                trial,
            })
        } else {
            Request::Paint(tile)
        };
        let sent = self.send(
            out,
            body,
            None,
            Some((Pending::Paint(tile), EDIT_WATCHDOG_MS)),
        );
        self.painting = sent.is_ok();
        if sent.is_err() {
            self.tiles.clear();
        } else if opens {
            self.worker_page = self.scene_page;
        }
    }

    /// Ask where the caret and the selection are, or for the selected text. The answer
    /// carries the number `ask` and is of the revision the worker has by then.
    pub fn caret(&mut self, request: CaretRequest, ask: u32) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready {
            let pending = match request.ask {
                CaretAsk::Copy(_) => Pending::Copy(ask),
                CaretAsk::Compose { .. } => Pending::Caret { ask, draft: true },
                _ => Pending::Caret { ask, draft: false },
            };
            let _ = self.send(
                &mut out,
                Request::Caret(request),
                None,
                Some((pending, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    fn describe(&mut self, out: &mut Vec<HostAction>) {
        let window = Window {
            start: 0,
            len: MAX_PATCH_NODES as u32,
        };
        let _ = self.send(
            out,
            Request::Describe(window),
            None,
            Some((Pending::Describe, EDIT_WATCHDOG_MS)),
        );
    }

    pub fn export(&mut self, format: LocalFormat) -> Result<Vec<HostAction>, WebErrorCode> {
        if self.stage != Stage::Ready || self.in_flight.is_some() || !self.queued.is_empty() {
            return Err(WebErrorCode::Conflict);
        }
        let mut out = Vec::new();
        self.send(
            &mut out,
            Request::Export(format),
            None,
            Some((Pending::Export(format), OPEN_WATCHDOG_MS)),
        )?;
        Ok(out)
    }

    /// Like [`Self::export`], but a save pressed right after an edit waits for that
    /// edit instead of failing.
    pub fn export_when_idle(
        &mut self,
        format: LocalFormat,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        self.save_when_idle(format, None)
    }

    /// The first half of a save: what would the file lose as it is after the last edit?
    /// Answered with [`HostAction::SceneLosses`], named in Arabic with `rtl`. Then
    /// [`Self::export_when_idle`] writes it. An answer that an edit has overtaken is not
    /// given: it is asked again after that edit, which goes into the file too.
    ///
    /// Until the shell writes the file, or says with [`Self::decline_save`] that it does
    /// not, the saves asked for later wait. So every one of them ends in a file or in
    /// [`HostAction::ExportFailed`], in the order they were asked for.
    pub fn losses_when_idle(
        &mut self,
        format: LocalFormat,
        rtl: bool,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        self.save_when_idle(format, Some(rtl))
    }

    fn save_when_idle(
        &mut self,
        format: LocalFormat,
        ask: Option<bool>,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        // The second half of a save the shell was asked about goes before the others.
        let answered = ask.is_none() && self.asking == Some(format);
        if answered || ask.is_some() {
            self.asking = None;
        }
        if !self.drafts.is_empty() {
            // The file would miss the edits that a fault held back.
            return Err(WebErrorCode::Conflict);
        }
        let asked =
            |p: &Pending| matches!(p, Pending::SceneLosses { format: f, .. } if *f == format);
        if ask.is_some() && self.pending.values().any(asked) {
            // The same save again. Edits made since then are in its file too.
            return Ok(Vec::new());
        }
        let waits = self.recovering
            || (self.stage == Stage::Ready
                && (!self.is_idle() || self.is_asking() || !self.export_waiting.is_empty()));
        if !waits {
            return self.save(format, ask);
        }
        self.wait_to_save(format, ask, answered);
        let mut out = Vec::new();
        self.send_waiting_export(&mut out);
        Ok(out)
    }

    /// Put a save in line, or make one of it and the save in the same format that is
    /// there already.
    fn wait_to_save(&mut self, format: LocalFormat, ask: Option<bool>, first: bool) {
        let same = self.export_waiting.iter().position(|save| save.0 == format);
        let before = same.and_then(|at| self.export_waiting.remove(at));
        let save = (format, ask.or(before.and_then(|save| save.1)));
        let at = if first {
            0
        } else {
            same.unwrap_or(self.export_waiting.len())
        };
        self.export_waiting.insert(at, save);
    }

    /// What a file would lose is being asked: the worker, or the user after it.
    fn is_asking(&self) -> bool {
        self.asking.is_some()
            || self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::SceneLosses { .. }))
    }

    /// The user was told what the file would lose and does not want it. The saves asked
    /// for after it go on.
    pub fn decline_save(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        self.asking = None;
        self.send_waiting_export(&mut out);
        out
    }

    /// A save has not ended yet.
    pub fn is_saving(&self) -> bool {
        !self.export_waiting.is_empty()
            || self.is_asking()
            || self
                .pending
                .values()
                .any(|pending| matches!(pending, Pending::Export(_)))
    }

    /// Take the formats of the saves that failed since this was last asked.
    pub fn take_failed_saves(&mut self) -> Vec<LocalFormat> {
        std::mem::take(&mut self.failed_saves)
    }

    fn save_failed(&mut self, out: &mut Vec<HostAction>, format: LocalFormat, code: WebErrorCode) {
        if matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7) {
            self.failed_saves.push(format);
        }
        out.push(HostAction::ExportFailed(code));
    }

    /// The worker that was to answer these saves is gone. The next one gets them before
    /// those that wait already, if they are to be sent again.
    fn lose_sent_saves(&mut self, out: &mut Vec<HostAction>, resend: bool) {
        let sent = |pending: &Pending| match pending {
            Pending::Export(format) => Some((*format, None)),
            Pending::SceneLosses { format, rtl } => Some((*format, Some(*rtl))),
            _ => None,
        };
        let lost: Vec<_> = self.pending.values().filter_map(sent).collect();
        for (format, ask) in lost.into_iter().rev() {
            if resend {
                self.wait_to_save(format, ask, true);
            } else {
                self.save_failed(out, format, WebErrorCode::Trap);
            }
        }
    }

    fn save(
        &mut self,
        format: LocalFormat,
        ask: Option<bool>,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        let Some(rtl) = ask else {
            return self.export(format);
        };
        if self.stage != Stage::Ready {
            return Err(WebErrorCode::Conflict);
        }
        let mut out = Vec::new();
        self.send(
            &mut out,
            Request::Scene(SceneRequest::Losses { rtl }),
            None,
            Some((Pending::SceneLosses { format, rtl }, OPEN_WATCHDOG_MS)),
        )?;
        Ok(out)
    }

    fn send_waiting_export(&mut self, out: &mut Vec<HostAction>) {
        if self.stage != Stage::Ready || !self.is_idle() {
            return;
        }
        if !self.drafts.is_empty() {
            // The file would miss the edits the last fault held back.
            return self.drop_waiting_export(out, WebErrorCode::Conflict);
        }
        while !self.is_asking() {
            let Some((format, ask)) = self.export_waiting.pop_front() else {
                return;
            };
            match self.save(format, ask) {
                Ok(actions) => out.extend(actions),
                Err(code) => self.save_failed(out, format, code),
            }
        }
    }

    fn drop_waiting_export(&mut self, out: &mut Vec<HostAction>, code: WebErrorCode) {
        for (format, _) in std::mem::take(&mut self.export_waiting) {
            self.save_failed(out, format, code);
        }
    }

    /// Ask something for a side panel. A recipient list comes with its bytes.
    pub fn studio_ask(
        &mut self,
        ask: StudioAsk,
        list: Option<Rc<[u8]>>,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        if self.stage != Stage::Ready || ask.engine() != self.engine {
            return Err(WebErrorCode::Conflict);
        }
        let mut out = Vec::new();
        if let StudioAsk::Recipients { tabs, .. } = ask {
            let list = list.ok_or(WebErrorCode::BadFrame)?;
            if list.is_empty() || list.len() > MAX_RECIPIENT_BYTES as usize {
                return Err(WebErrorCode::Limit);
            }
            self.send_recipients(&mut out, (tabs, list));
            return Ok(out);
        }
        let topic = StudioTopic::of(&ask);
        self.send(
            &mut out,
            Request::Studio(ask),
            None,
            Some((Pending::Studio(topic), OPEN_WATCHDOG_MS)),
        )?;
        Ok(out)
    }

    fn send_recipients(&mut self, out: &mut Vec<HostAction>, (tabs, list): (bool, Rc<[u8]>)) {
        let ask = StudioAsk::Recipients {
            tabs,
            len: u32::try_from(list.len()).unwrap_or(u32::MAX),
        };
        let sent = self.send(
            out,
            Request::Studio(ask),
            Some(Rc::clone(&list)),
            Some((Pending::Studio(StudioTopic::Recipients), OPEN_WATCHDOG_MS)),
        );
        if sent.is_ok() {
            self.offered.push_back((tabs, list));
        }
    }

    /// Request a fresh Wathaeq PDF document summary and security report.
    pub fn pdf_inspect(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Wathaeq {
            let _ = self.send(
                &mut out,
                Request::Pdf(PdfRequest::Inspect),
                None,
                Some((Pending::PdfInspect, OPEN_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Request on-demand metadata for any page index `0..page_count` (including past 512).
    pub fn pdf_page_meta(&mut self, index: u32) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Wathaeq {
            let _ = self.send(
                &mut out,
                Request::Pdf(PdfRequest::PageMeta { index }),
                None,
                Some((Pending::PdfPageMeta(index), EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Resolve a live page slot to its current index and metadata (used past 512 pages).
    pub fn pdf_page_meta_by_slot(&mut self, slot: PageSlotId) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Wathaeq {
            let _ = self.send(
                &mut out,
                Request::Pdf(PdfRequest::PageMetaBySlot(slot)),
                None,
                Some((Pending::PdfPageMetaBySlot(slot), EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Send a transient PDF unlock input. Never stored in the journal or source.
    pub fn pdf_unlock(&mut self, input: UnlockInput) -> Result<Vec<HostAction>, WebErrorCode> {
        if self.stage != Stage::Ready || self.engine != WebEngine::Wathaeq {
            return Err(WebErrorCode::Conflict);
        }
        let mut out = Vec::new();
        self.send(
            &mut out,
            Request::Pdf(PdfRequest::Unlock(input)),
            None,
            Some((Pending::PdfUnlock, OPEN_WATCHDOG_MS)),
        )?;
        Ok(out)
    }

    /// Run a bounded in-memory search in the Wathaeq worker, cancelling any superseded search.
    pub fn pdf_search(&mut self, query: PdfSearchQuery) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Wathaeq {
            let old_searches: Vec<u32> = self
                .pending
                .iter()
                .filter_map(|(req_id, p)| matches!(p, Pending::PdfSearch).then_some(*req_id))
                .collect();
            for req_id in old_searches {
                let _ = self.send(&mut out, Request::Cancel(req_id), None, None);
            }
            let _ = self.send(
                &mut out,
                Request::Pdf(PdfRequest::Search(query)),
                None,
                Some((Pending::PdfSearch, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Replace the queued PDF region tiles for a new view. Increments `view` and sends
    /// `Request::Cancel` for superseded in-flight tiles so delayed frames are discarded.
    pub fn set_pdf_tiles(&mut self, tiles: Vec<PdfTileRequest>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage != Stage::Ready || self.engine != WebEngine::Wathaeq || !self.visible {
            return out;
        }
        let stale_tiles: Vec<u32> = self
            .pending
            .iter()
            .filter_map(|(req_id, p)| matches!(p, Pending::PdfTile { .. }).then_some(*req_id))
            .collect();
        for req_id in stale_tiles {
            let _ = self.send(&mut out, Request::Cancel(req_id), None, None);
        }
        self.view = self.view.wrapping_add(1);
        self.pdf_page_open = tiles.iter().filter(|req| !req.thumbnail).count();
        self.pdf_page_lost = false;
        self.pdf_tiles = tiles.into_iter().map(|req| (req, 0)).collect();
        self.pump_pdf_tiles(&mut out);
        out
    }

    /// Request fresh Jadawel workbook metadata and recalculation status.
    pub fn sheet_inspect(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::Inspect),
                None,
                Some((Pending::SheetInspect, OPEN_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Synchronize the Jadawel viewport and retrieve the bounded accessible grid patch.
    pub fn sheet_sync_viewport(&mut self, vp: GridViewport) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::SyncViewport(vp)),
                None,
                Some((
                    Pending::SheetSync {
                        nav_epoch: vp.nav_epoch,
                        nav_seq: vp.nav_seq,
                    },
                    EDIT_WATCHDOG_MS,
                )),
            );
            self.schedule_paint(&mut out);
        }
        out
    }

    /// Hit-test CSS viewport coordinates in the active Jadawel sheet.
    pub fn sheet_hit_test(
        &mut self,
        id: u32,
        viewport: GridViewport,
        x_px: i32,
        y_px: i32,
    ) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::HitTest {
                    viewport,
                    x_px,
                    y_px,
                }),
                None,
                Some((Pending::SheetHit(id), EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    pub fn sheet_clipboard(&mut self, id: u32, source: SheetRange, cut: bool) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready
            && self.engine == WebEngine::Jadawel
            && self.is_settled()
            && source.is_valid()
        {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::Clipboard { source, cut }),
                None,
                Some((Pending::SheetClipboard(id), EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Inspect one cell for formula bar hydration.
    pub fn sheet_cell_detail(&mut self, at: CellRef) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::CellDetail { at }),
                None,
                Some((Pending::SheetCell, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Find the whole-sheet Excel data edge for `Ctrl+Arrow` / `End+Arrow` / `Ctrl+Shift+Arrow`.
    #[allow(clippy::too_many_arguments)]
    pub fn sheet_find_edge(
        &mut self,
        sheet: SheetId,
        from_row: u32,
        from_col: u32,
        direction: GridNavDirection,
        extend: bool,
        nav_epoch: u32,
        nav_seq: u64,
    ) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::FindEdge {
                    sheet,
                    from_row: RowId(from_row),
                    from_col: ColId(from_col),
                    direction,
                    extend,
                    nav_epoch,
                    nav_seq,
                }),
                None,
                Some((Pending::SheetEdge { nav_epoch, nav_seq }, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Find where `Shift+Arrow` moves the far end of a selection that can meet merged cells.
    pub fn sheet_extend_selection(
        &mut self,
        sheet: SheetId,
        anchor: (u32, u32),
        from: (u32, u32),
        direction: GridNavDirection,
        nav_epoch: u32,
        nav_seq: u64,
    ) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Jadawel {
            let _ = self.send(
                &mut out,
                Request::Sheet(SheetRequest::ExtendSelection {
                    sheet,
                    anchor_row: RowId(anchor.0),
                    anchor_col: ColId(anchor.1),
                    from_row: RowId(from.0),
                    from_col: ColId(from.1),
                    direction,
                    nav_epoch,
                    nav_seq,
                }),
                None,
                Some((Pending::SheetEdge { nav_epoch, nav_seq }, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Explicitly export one Jadawel sheet as delimited text (CSV/TSV) with formula neutralization.
    pub fn sheet_export_delimited(
        &mut self,
        sheet: SheetId,
        delimiter: u8,
    ) -> Result<Vec<HostAction>, WebErrorCode> {
        if self.stage != Stage::Ready
            || self.engine != WebEngine::Jadawel
            || self.in_flight.is_some()
            || !self.queued.is_empty()
        {
            return Err(WebErrorCode::Conflict);
        }
        let mut out = Vec::new();
        self.send(
            &mut out,
            Request::Sheet(SheetRequest::ExportDelimited { sheet, delimiter }),
            None,
            Some((Pending::Export(LocalFormat::Csv), OPEN_WATCHDOG_MS)),
        )?;
        Ok(out)
    }

    fn pump_pdf_tiles(&mut self, out: &mut Vec<HostAction>) {
        if self.stage != Stage::Ready || !self.visible {
            return;
        }
        let max_credits = usize::from(self.ledger.credits().min(FRAME_CREDITS));
        let available = max_credits.saturating_sub(self.ledger.live());
        while self.pdf_in_flight < available {
            let Some((tile, retries)) = self.pdf_tiles.pop_front() else {
                break;
            };
            let sent = self.send(
                out,
                Request::Pdf(PdfRequest::RenderTile(tile)),
                None,
                Some((Pending::PdfTile { req: tile, retries }, EDIT_WATCHDOG_MS)),
            );
            if sent.is_ok() {
                self.pdf_in_flight += 1;
            } else {
                let lost = std::iter::once(&tile)
                    .chain(self.pdf_tiles.iter().map(|(tile, _)| tile))
                    .filter(|tile| !tile.thumbnail)
                    .count();
                self.pdf_tiles.clear();
                self.pdf_parts_ended(out, lost, true);
                break;
            }
        }
    }

    /// So many parts of the page in view were drawn, or will not come (`lost`). After the last
    /// one the page is told if any is missing.
    fn pdf_parts_ended(&mut self, out: &mut Vec<HostAction>, parts: usize, lost: bool) {
        if self.pdf_page_open > 0 && parts > 0 {
            self.pdf_page_open = self.pdf_page_open.saturating_sub(parts);
            self.pdf_page_lost |= lost;
            if self.pdf_page_open == 0 && self.pdf_page_lost {
                out.push(HostAction::PdfPageFailed);
            }
        }
    }

    /// Request a fresh Rosoom diagram or Shara2e7 deck summary.
    pub fn scene_inspect(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready
            && matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7)
        {
            let _ = self.send(
                &mut out,
                Request::Scene(SceneRequest::Inspect),
                None,
                Some((Pending::SceneInspect, OPEN_WATCHDOG_MS)),
            );
        }
        out
    }

    /// Fetch full untruncated notes and shapes for one Shara2e7 slide.
    pub fn scene_slide_detail(&mut self, slide: u64) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready && self.engine == WebEngine::Shara2e7 {
            let _ = self.send(
                &mut out,
                Request::Scene(SceneRequest::SlideDetail { slide }),
                None,
                Some((Pending::SceneSlideDetail(slide), EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// The caret went into the text of `target`, or left it. The page is drawn again
    /// without that text, or with it.
    pub fn scene_edit_text(&mut self, target: Option<SceneTarget>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.scene_text != target {
            self.scene_text = target;
            self.view = self.view.wrapping_add(1);
            let last = self.queued.back();
            let last = last.or(self.in_flight.as_ref().map(|edit| &edit.op));
            self.text_left = Some(last.map(|op| op.id));
            if self.stage == Stage::Ready {
                if target.is_some() && !self.has_faces {
                    for family in [FaceFamily::Carlito, FaceFamily::NotoNaskhArabic] {
                        let _ = self.send(
                            &mut out,
                            Request::Scene(SceneRequest::Face(family)),
                            None,
                            Some((Pending::SceneFace(family), EDIT_WATCHDOG_MS)),
                        );
                    }
                    // The Arabic font has all weights in one file.
                    if self.wants_bold() {
                        let family = FaceFamily::Carlito;
                        let _ = self.send(
                            &mut out,
                            Request::Scene(SceneRequest::BoldFace(family)),
                            None,
                            Some((Pending::SceneBoldFace(family), EDIT_WATCHDOG_MS)),
                        );
                    }
                }
                self.ask_text_style(&mut out);
                self.schedule_paint(&mut out);
            } else if self.stage == Stage::Failed {
                self.text_is_not_drawn(&mut out);
            }
        }
        out
    }

    /// Something is dragged, and the diagram is drawn as `trial` would leave it. Only the
    /// newest one waits while another is drawn, so the last one always comes. `None`: the
    /// drag is over. Its edit has been sent before that, if there is one.
    pub fn scene_try(&mut self, trial: Option<SceneTrial>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.engine != WebEngine::Rosoom || self.trial == trial {
            return out;
        }
        let before = std::mem::replace(&mut self.trial, trial);
        self.trial_again = false;
        if self.trial.is_none() {
            // Only its own edit ends a drag where it was seen last. Another one that is on
            // its way says nothing about a drag that was given up.
            let newest = self.queued.back();
            let newest = newest.or(self.in_flight.as_ref().map(|edit| &edit.op));
            self.landing = matches!(
                (before, newest.map(|op| &op.command)),
                (Some(SceneTrial::Edit(tried)), Some(Command::SceneOp(sent))) if tried == *sent
            );
            if !self.landing {
                // Nothing comes of it. A picture still on its way is not shown any more.
                self.view = self.view.wrapping_add(1);
            }
        }
        self.schedule_paint(&mut out);
        out
    }

    /// A connector is selected and shows its handles, this is held of it, or none is.
    pub fn scene_line(&mut self, line: Option<LineAsk>) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.engine == WebEngine::Rosoom && self.scene_line != line {
            self.scene_line = line;
            if self.stage == Stage::Ready {
                self.ask_line(&mut out);
            }
        }
        out
    }

    fn ask_line(&mut self, out: &mut Vec<HostAction>) {
        self.line_due = true;
        self.send_line(out);
    }

    fn line_is_asked(&self) -> bool {
        let mut pending = self.pending.values();
        pending.any(|pending| matches!(pending, Pending::SceneLine(_)))
    }

    /// One question at a time, so the newest is never far behind the pointer. It waits for
    /// edits that are not sent yet, or what was let go would jump back.
    fn send_line(&mut self, out: &mut Vec<HostAction>) {
        if !self.line_due || !self.queued.is_empty() || self.line_is_asked() {
            return;
        }
        self.line_due = false;
        if let Some(line) = self.scene_line {
            let _ = self.send(
                out,
                Request::Scene(SceneRequest::Line(line)),
                None,
                Some((Pending::SceneLine(line), EDIT_WATCHDOG_MS)),
            );
        }
    }

    /// An edit was answered. A question that is still open was sent after it.
    fn line_after_edit(&mut self, out: &mut Vec<HostAction>) {
        if !self.line_is_asked() {
            self.ask_line(out);
        }
    }

    fn ask_text_style(&mut self, out: &mut Vec<HostAction>) {
        let _ = self.send(
            out,
            Request::Scene(SceneRequest::EditText(self.scene_text)),
            None,
            Some((Pending::SceneText(self.scene_text), EDIT_WATCHDOG_MS)),
        );
    }

    /// Run a rotation-aware hit-test inside the active Rosoom or Shara2e7 worker.
    pub fn scene_hit_test(&mut self, page_or_slide: u64, point: ScenePoint) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.stage == Stage::Ready
            && matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7)
        {
            let _ = self.send(
                &mut out,
                Request::Scene(SceneRequest::HitTest {
                    page_or_slide,
                    point,
                }),
                None,
                Some((Pending::SceneHit, EDIT_WATCHDOG_MS)),
            );
        }
        out
    }

    /// The slide on screen is shown larger or smaller now: draw it for that size. Nothing
    /// happens when it has that size, or when no slide is shown.
    pub fn slide_long_edge(&mut self, long_edge: u32) -> Vec<HostAction> {
        match self.shown_slide {
            Some((slide, old)) if old != long_edge => {
                self.scene_render_slide(slide, long_edge, false)
            }
            _ => Vec::new(),
        }
    }

    /// The longer side `slide` was last asked for in, if it is the one on screen.
    pub fn long_edge_of(&self, slide: u64) -> Option<u32> {
        self.shown_slide
            .filter(|(shown, _)| *shown == slide)
            .map(|(_, long_edge)| long_edge)
    }

    /// Nobody changed the slide for a while. If it was drawn smaller than asked, it may fit in
    /// its full size by now: ask for it once more, and only once until the next change. A
    /// diagram is drawn with all pixels of the screen now, part by part.
    pub fn sharpen(&mut self) -> Vec<HostAction> {
        let mut out = Vec::new();
        if self.engine == WebEngine::Rosoom {
            if self.no_sharp {
                return out;
            }
            if self.stage == Stage::Ready && (self.sharp_asked || !self.is_idle()) {
                // An edit that is refused draws nothing that would end in another try.
                self.rests(&mut out);
            } else if self.is_at_rest() && self.sharp_shown.is_none() {
                self.pictures = self.pictures.wrapping_add(1);
                self.sharp_tiles = self.sharp.map(plan_grid).unwrap_or_default().into();
                self.next_sharp(&mut out);
            }
            return out;
        }
        // A picture that is on its way, or comes after an edit, says for itself how it is.
        let rests = self.stage == Stage::Ready && self.visible && self.is_idle();
        if self.is_soft && rests && !self.is_painting() && self.shown_slide.is_some() {
            self.sharpened = Some((self.rev, self.view));
            self.schedule_paint(&mut out);
        }
        out
    }

    /// Render a single Shara2e7 slide or thumbnail within the shared frame-credit budget.
    pub fn scene_render_slide(
        &mut self,
        slide: u64,
        long_edge: u32,
        thumbnail: bool,
    ) -> Vec<HostAction> {
        let mut out = Vec::new();
        let render = SlideRender {
            slide,
            long_edge,
            thumbnail,
            again: false,
        };
        if !thumbnail && self.engine == WebEngine::Shara2e7 {
            let shown = Some((slide, long_edge));
            if self.shown_slide != shown {
                self.shown_slide = shown;
                self.view = self.view.wrapping_add(1);
            } else if self.painting {
                // The same picture is on its way. If it turns out to be outdated, it is
                // asked for again.
                return out;
            }
            self.schedule_paint(&mut out);
            return out;
        }
        // A small picture for the list does not stand in for a larger one.
        self.late
            .retain(|old| !old.thumbnail || old.slide != slide || old.long_edge > long_edge);
        if self.stage == Stage::Ready && self.engine == WebEngine::Shara2e7 {
            if self.visible {
                self.render_slide(&mut out, render);
            } else {
                self.render_later(render);
            }
        }
        out
    }

    fn render_slide(&mut self, out: &mut Vec<HostAction>, render: SlideRender) {
        let sent = self.send(
            out,
            Request::Scene(SceneRequest::RenderSlide {
                slide: render.slide,
                long_edge: render.long_edge,
                thumbnail: render.thumbnail,
            }),
            None,
            Some((Pending::SceneRenderSlide(render), EDIT_WATCHDOG_MS)),
        );
        if !render.thumbnail {
            self.painting = sent.is_ok();
            self.paint_dirty = false;
            self.late.retain(|old| old.thumbnail);
        }
    }

    /// The picture did not come, but it is still wanted: ask for it when nothing else is
    /// on its way. A slide that is shown in full has to be the last one asked for.
    fn render_later(&mut self, render: SlideRender) {
        let same = |other: &SlideRender| {
            (other.slide, other.thumbnail) == (render.slide, render.thumbnail)
                && other.long_edge >= render.long_edge
        };
        let asked = self
            .pending
            .values()
            .any(|p| matches!(p, Pending::SceneRenderSlide(other) if same(other)));
        let wanted = render.thumbnail || self.shown_slide == Some((render.slide, render.long_edge));
        if wanted && !asked && !self.late.iter().any(same) {
            self.late.push_back(SlideRender {
                again: true,
                ..render
            });
        }
    }

    /// One message from the worker of `generation`.
    pub fn reply(&mut self, generation: u32, header: &[u8], arrived: Arrived) -> Vec<HostAction> {
        let mut out = Vec::new();
        // Whatever happens, a transferred payload is drawn or closed exactly once.
        let discard = |out: &mut Vec<HostAction>| {
            if arrived != Arrived::None {
                out.push(HostAction::Discard);
            }
        };
        if generation != self.generation || matches!(self.stage, Stage::Idle | Stage::Failed) {
            discard(&mut out);
            return out;
        }
        let envelope = match Envelope::<Reply>::decode(header) {
            Ok(envelope) => envelope,
            Err(_) => {
                discard(&mut out);
                self.fail(&mut out, Fault::Decode);
                return out;
            }
        };
        if envelope.session != self.session || envelope.generation != self.generation {
            discard(&mut out);
            return out;
        }
        let actual = match arrived {
            Arrived::None => Attachment::None,
            Arrived::Bytes(len) => Attachment::Bytes(len),
            Arrived::Bitmap => Attachment::Bitmap,
            Arrived::Other => {
                discard(&mut out);
                self.fail(&mut out, Fault::Transfer);
                return out;
            }
        };
        if check_attachment(envelope.body.expected_attachment(), actual).is_err() {
            discard(&mut out);
            self.fail(&mut out, Fault::Transfer);
            return out;
        }
        let Some(pending) = self.pending.remove(envelope.request) else {
            discard(&mut out);
            return out;
        };
        let request = envelope.request;
        match (pending, envelope.body) {
            (Pending::Hello, Reply::Ready(caps)) => self.on_ready(&mut out, request, caps),
            (
                Pending::Hello,
                Reply::Failed {
                    code: WebErrorCode::BadVersion,
                    ..
                },
            ) if self.nosos_paragraphs_offered && !self.has_set_paragraphs() => {
                // The same release from before paragraphs were set, or another one. The plain
                // greeting tells them apart. From here on nothing that it cannot do is queued.
                self.nosos_paragraphs_missing = true;
                self.hello(&mut out, false);
            }
            (Pending::Hello, Reply::Failed { code, .. }) => {
                self.stop(&mut out, EngineStatus::Stopped(code));
            }
            (Pending::Install(id), Reply::Installed(got)) if id == got => {
                self.font_epoch = self.font_epoch.wrapping_add(1).max(1);
                match self.stage {
                    Stage::Installing if id == PackId::Base && self.wants_bold() => {
                        self.want_pack(&mut out, PackId::Weights);
                    }
                    Stage::Installing => self.open_document(&mut out),
                    // A late optional pack makes older geometry obsolete.
                    Stage::Ready => {
                        if self.shown_slide.is_some() {
                            self.view = self.view.wrapping_add(1);
                        }
                        self.schedule_paint(&mut out);
                    }
                    _ => {}
                }
            }
            (Pending::Install(id), Reply::Failed { .. }) => self.goes_on_without(&mut out, id),
            (Pending::Open, Reply::Opened(meta)) => {
                self.meta = Some(meta);
                self.rev = 0;
                self.fingerprint = meta.fingerprint;
                self.send_replay(&mut out, 0);
            }
            (Pending::Open, Reply::NeedPack(id)) => {
                self.stage = Stage::Installing;
                self.want_pack(&mut out, id);
            }
            (Pending::Open, Reply::Failed { code, .. }) => {
                self.stop(&mut out, EngineStatus::Stopped(code));
            }
            (Pending::Replay(index), Reply::Applied { id, next, patch }) => {
                let reproduced = self.journal.entries().get(index).is_some_and(|entry| {
                    entry.op.id == id
                        && entry.next == next
                        && entry.fingerprint == patch.fingerprint
                });
                if reproduced {
                    self.rev = next;
                    self.fingerprint = patch.fingerprint;
                    self.send_replay(&mut out, index + 1);
                } else {
                    self.diverged(&mut out);
                }
            }
            (Pending::Replay(_), Reply::Failed { .. }) => self.diverged(&mut out),
            (Pending::Edit, Reply::Applied { id, next, patch }) => {
                let Some(edit) = self.in_flight.take() else {
                    return out;
                };
                let reshaped = match &edit.op.command {
                    Command::SceneOp(SceneOp::Press { .. }) => true,
                    Command::SceneOp(
                        SceneOp::Move { .. }
                        | SceneOp::Resize { .. }
                        | SceneOp::Rotate { .. }
                        | SceneOp::Bend { .. }
                        | SceneOp::RemoveBend { .. }
                        | SceneOp::SetEnd { .. }
                        | SceneOp::Line(_),
                    ) => true,
                    // The open text has the colour of its shape, also after Undo.
                    Command::SceneOp(
                        SceneOp::Format { .. }
                        | SceneOp::FormatAll { .. }
                        | SceneOp::Undo
                        | SceneOp::Redo,
                    ) => true,
                    // A box on a slide can grow with its text, and text can shrink to fit.
                    Command::SceneOp(SceneOp::Type(_)) => self.engine == WebEngine::Shara2e7,
                    _ => false,
                };
                if edit.op.id != id || self.rev.checked_add(1) != Some(next) {
                    self.journal.release(edit.reserved);
                    self.drafts.push(edit.op);
                    self.fail(&mut out, Fault::Decode);
                    return out;
                }
                let table = matches!(edit.op.command, Command::Grid(GridEdit::CreateTable { .. }));
                self.journal.record(
                    edit.reserved,
                    Entry {
                        op: edit.op,
                        next,
                        fingerprint: patch.fingerprint,
                    },
                    self.fingerprint,
                );
                self.rev = next;
                self.fingerprint = patch.fingerprint;
                // A user edit acknowledged by this worker is the only progress that
                // ends a fault episode. Replayed edits and painted frames do not count.
                self.restarts_in_episode = 0;
                // Blocks moved: every node after the change is described again, once
                // the edits typed behind it are through.
                self.redescribe |= patch.status == PatchStatus::Partial;
                out.push(HostAction::Patch(patch));
                if self.engine == WebEngine::Wathaeq {
                    let _ = self.send(
                        &mut out,
                        Request::Pdf(PdfRequest::Inspect),
                        None,
                        Some((Pending::PdfInspect, EDIT_WATCHDOG_MS)),
                    );
                } else if matches!(self.engine, WebEngine::Rosoom | WebEngine::Shara2e7) {
                    let _ = self.send(
                        &mut out,
                        Request::Scene(SceneRequest::Inspect),
                        None,
                        Some((Pending::SceneInspect, EDIT_WATCHDOG_MS)),
                    );
                    if reshaped && self.scene_text.is_some() {
                        // A text that is still open goes along with its shape.
                        self.ask_text_style(&mut out);
                    }
                }
                if self.engine == WebEngine::Jadawel {
                    if table {
                        out.push(HostAction::SheetTableCreated);
                    }
                    self.sheet_behind = true;
                    let _ = self.send(
                        &mut out,
                        Request::Sheet(SheetRequest::Inspect),
                        None,
                        Some((Pending::SheetInspect, EDIT_WATCHDOG_MS)),
                    );
                }
                self.pump_edits(&mut out);
                self.line_after_edit(&mut out);
                self.send_waiting_export(&mut out);
                if self.redescribe && self.in_flight.is_none() && self.queued.is_empty() {
                    self.redescribe = false;
                    self.describe(&mut out);
                }
                if self.hurries() {
                    self.undrawn += 1;
                } else {
                    self.undrawn = 0;
                    self.schedule_paint(&mut out);
                }
            }
            (
                Pending::Edit,
                Reply::Failed {
                    code: WebErrorCode::Unchanged,
                    ..
                },
            ) => {
                if let Some(edit) = self.in_flight.take() {
                    self.journal.release(edit.reserved);
                    if matches!(edit.op.command, Command::Studio(_)) {
                        out.push(HostAction::StudioUnchanged);
                    }
                }
                out.push(HostAction::EditUnchanged {
                    rev: self.rev.saturating_add(1),
                });
                self.pump_edits(&mut out);
                self.line_after_edit(&mut out);
                self.send_waiting_export(&mut out);
                if self.redescribe && self.in_flight.is_none() && self.queued.is_empty() {
                    self.redescribe = false;
                    self.describe(&mut out);
                }
                // What was tried last may still be on the page.
                if self.text_left.is_some()
                    || self.landing
                    || self.trial.is_some()
                    || std::mem::take(&mut self.undrawn) > 0
                {
                    self.schedule_paint(&mut out);
                }
            }
            (Pending::Edit, Reply::Failed { code, .. }) => {
                let mut refused = Vec::new();
                if let Some(edit) = self.in_flight.take() {
                    self.journal.release(edit.reserved);
                    refused.push(edit.op);
                }
                // Later edits were typed on top of the refused one. They are not sent, but
                // kept for the shell to offer again.
                refused.extend(self.queued.drain(..));
                // A panel says itself that its change was not made. Other edits behind it are
                // offered again as usual.
                let studio = |op: &Op| matches!(op.command, Command::Studio(_));
                let of_panel = refused.first().is_some_and(studio);
                if of_panel {
                    out.push(HostAction::StudioRefused(code));
                    refused.retain(|op| !studio(op));
                }
                if !of_panel || !refused.is_empty() {
                    out.push(HostAction::EditRejected(code));
                }
                self.refused.append(&mut refused);
                self.drop_waiting_export(&mut out, code);
                self.request_scene_inspect(&mut out);
                self.line_after_edit(&mut out);
                if self.engine == WebEngine::Jadawel {
                    self.sheet_behind = true;
                    self.sheet_answered(&mut out, false);
                }
                if self.text_left.is_some()
                    || self.landing
                    || self.trial.is_some()
                    || std::mem::take(&mut self.undrawn) > 0
                {
                    self.schedule_paint(&mut out);
                }
                if std::mem::take(&mut self.redescribe) {
                    self.describe(&mut out);
                }
            }
            (Pending::Paint(tile), Reply::Frame(frame)) => {
                self.on_frame(&mut out, tile, frame, envelope.rev, envelope.view);
            }
            (Pending::Sharp { tile, of }, Reply::Frame(frame)) => {
                let asked = (envelope.rev, envelope.view, of);
                self.on_sharp(&mut out, tile, frame, asked);
            }
            (Pending::Redraw { picture, of }, Reply::Scene(SceneReply::Redrawn(redrawn))) => {
                let asked = (envelope.rev, envelope.view, of);
                self.on_redrawn(&mut out, redrawn, picture, asked);
            }
            (Pending::Redraw { .. }, Reply::NeedPack(_) | Reply::Failed { .. }) => {
                self.painting = false;
                self.sharp_asked = false;
                // A drag that cannot be done leaves what is on screen. Without one there is
                // something to show, and the usual picture does that. The sharp one may have
                // got another place meanwhile, and be gone already.
                let again = match self.trial {
                    Some(_) => !std::mem::replace(&mut self.trial_again, true),
                    None => {
                        self.sharp_shown = None;
                        true
                    }
                };
                if std::mem::take(&mut self.paint_dirty) || again {
                    self.schedule_paint(&mut out);
                }
            }
            // What is on screen stays.
            (Pending::Sharp { .. }, Reply::NeedPack(_) | Reply::Failed { .. }) => {
                self.sharp_asked = false;
                self.sharp_tiles.clear();
            }
            (Pending::Paint(_), Reply::NeedPack(id)) => {
                self.painting = false;
                self.tiles.clear();
                self.want_pack(&mut out, id);
            }
            (Pending::Paint(_), Reply::Failed { .. }) => {
                self.painting = false;
                self.tiles.clear();
                // The hand may rest now: without another move nothing would ask for it.
                let again = self.trial.is_some() && !std::mem::replace(&mut self.trial_again, true);
                if std::mem::take(&mut self.paint_dirty) || again {
                    self.schedule_paint(&mut out);
                } else {
                    self.text_is_not_drawn(&mut out);
                }
            }
            (Pending::Describe, Reply::Semantics(patch)) => out.push(HostAction::Patch(patch)),
            (Pending::Caret { ask, draft }, Reply::View(view)) => {
                out.push(HostAction::View { ask, view });
                // An unfinished word came, changed or went, without an edit.
                let shown = std::mem::replace(&mut self.drafted, draft);
                if draft || shown {
                    self.schedule_paint(&mut out);
                }
            }
            (Pending::Caret { ask, .. } | Pending::Copy(ask), Reply::Failed { code, .. }) => {
                out.push(HostAction::ViewFailed { ask, code });
                if std::mem::take(&mut self.drafted) {
                    self.schedule_paint(&mut out);
                }
            }
            (Pending::Copy(ask), Reply::Bytes { .. }) => out.push(HostAction::Copied { ask }),
            (Pending::Describe, Reply::Failed { .. }) => {}
            (Pending::Export(format), Reply::Bytes { len }) => {
                out.push(HostAction::Exported { format, len });
            }
            (Pending::Export(format), Reply::Failed { code, .. }) => {
                self.save_failed(&mut out, format, code);
            }
            (Pending::PdfInspect, Reply::Pdf(PdfReply::Document(summary))) => {
                out.push(HostAction::PdfDocument(summary));
            }
            (Pending::PdfInspect, Reply::Failed { code, .. }) => {
                out.push(HostAction::PdfInspectFailed(code));
            }
            (
                Pending::PdfPageMeta(_) | Pending::PdfPageMetaBySlot(_),
                Reply::Pdf(PdfReply::PageMeta { index, page }),
            ) => {
                out.push(HostAction::PdfPageMeta { index, page });
            }
            (
                Pending::PdfPageMeta(_) | Pending::PdfPageMetaBySlot(_),
                Reply::Failed { code, .. },
            ) => {
                out.push(HostAction::PdfPageMetaFailed(code));
            }
            (Pending::PdfUnlock, Reply::Pdf(PdfReply::Document(summary))) => {
                // Send `Describe` BEFORE emitting `HostAction::PdfDocument(summary)`: the UI
                // listener synchronously queues `RenderTile` requests when it receives the
                // document summary, and posting `Describe` first preserves monotonic request
                // ordering into the worker dispatcher.
                let window = Window {
                    start: 0,
                    len: MAX_PATCH_NODES as u32,
                };
                let _ = self.send(
                    &mut out,
                    Request::Describe(window),
                    None,
                    Some((Pending::Describe, EDIT_WATCHDOG_MS)),
                );
                out.push(HostAction::PdfDocument(summary));
            }
            (Pending::PdfUnlock, Reply::Failed { code, .. }) => {
                out.push(HostAction::PdfUnlockFailed(code));
            }
            (Pending::PdfSearch, Reply::Pdf(PdfReply::SearchResults(results))) => {
                out.push(HostAction::PdfSearch(results));
            }
            (Pending::PdfSearch, Reply::Failed { .. }) => {}
            (Pending::PdfTile { req, .. }, Reply::Frame(frame)) => {
                self.on_pdf_tile_frame(&mut out, req, frame, envelope.rev, envelope.view);
            }
            (Pending::PdfTile { .. }, Reply::NeedPack(id)) => {
                self.pdf_in_flight = self.pdf_in_flight.saturating_sub(1);
                self.pdf_tiles.clear();
                self.want_pack(&mut out, id);
            }
            (Pending::PdfTile { req, retries }, Reply::Failed { code, .. }) => {
                self.pdf_in_flight = self.pdf_in_flight.saturating_sub(1);
                // An answer for an older view says nothing about the page in view.
                if envelope.view == self.view && envelope.rev == self.rev {
                    if matches!(code, WebErrorCode::Conflict | WebErrorCode::Cancelled)
                        && retries < MAX_PDF_TILE_CONFLICT_RETRIES
                    {
                        self.pdf_tiles.push_front((req, retries + 1));
                    } else {
                        self.pdf_parts_ended(&mut out, usize::from(!req.thumbnail), true);
                    }
                }
                self.pump_pdf_tiles(&mut out);
            }
            (Pending::SheetInspect, Reply::Sheet(SheetReply::Workbook(summary))) => {
                out.push(HostAction::SheetWorkbook(summary));
                self.sheet_answered(&mut out, false);
            }
            (Pending::SheetSync { .. }, Reply::Sheet(SheetReply::Grid(patch))) => {
                out.push(HostAction::SheetGrid(patch));
                self.sheet_answered(&mut out, true);
            }
            (Pending::SheetHit(id), Reply::Sheet(SheetReply::Hit(hit))) => {
                out.push(HostAction::SheetHit { id, hit: Some(hit) });
            }
            // The click is not lost: the shell is told that nothing was found there.
            (Pending::SheetHit(id), Reply::Failed { .. }) => {
                out.push(HostAction::SheetHit { id, hit: None });
            }
            (Pending::SheetClipboard(id), Reply::Sheet(SheetReply::Clipboard(text))) => {
                out.push(HostAction::SheetClipboard(
                    id,
                    (envelope.rev == self.rev).then_some(text),
                ));
            }
            (Pending::SheetClipboard(id), Reply::Failed { .. }) => {
                out.push(HostAction::SheetClipboard(id, None));
            }
            (Pending::SheetCell, Reply::Sheet(SheetReply::Cell(cell))) => {
                out.push(HostAction::SheetCell(cell));
            }
            (Pending::SheetEdge { .. }, Reply::Sheet(SheetReply::Edge(edge))) => {
                out.push(HostAction::SheetEdge(edge));
            }
            (Pending::SheetSync { nav_epoch, nav_seq }, Reply::Failed { .. }) => {
                out.push(HostAction::SheetNavFailed {
                    jump: false,
                    nav_epoch,
                    nav_seq,
                });
                self.sheet_answered(&mut out, true);
            }
            (Pending::SheetEdge { nav_epoch, nav_seq }, Reply::Failed { .. }) => {
                out.push(HostAction::SheetNavFailed {
                    jump: true,
                    nav_epoch,
                    nav_seq,
                });
            }
            (Pending::SheetInspect | Pending::SheetCell, Reply::Failed { .. }) => {
                self.sheet_answered(&mut out, false);
            }
            (Pending::SceneInspect, Reply::Scene(SceneReply::Diagram(summary))) => {
                out.push(HostAction::SceneDiagram(summary));
            }
            (Pending::SceneInspect, Reply::Scene(SceneReply::Deck(summary))) => {
                out.push(HostAction::SceneDeck(summary));
            }
            (Pending::SceneInspect, Reply::Failed { code, .. }) => {
                out.push(HostAction::SceneInspectFailed(code));
            }
            (Pending::SceneSlideDetail(_), Reply::Scene(SceneReply::SlideDetail(detail))) => {
                out.push(HostAction::SceneSlideDetail {
                    rev: envelope.rev,
                    detail,
                });
            }
            (Pending::SceneSlideDetail(slide), Reply::Failed { code, .. }) => {
                out.push(HostAction::SceneSlideDetailFailed { slide, code });
            }
            (Pending::SceneHit, Reply::Scene(SceneReply::Hit(target))) => {
                out.push(HostAction::SceneHit(target));
            }
            (Pending::SceneHit, Reply::Failed { .. }) => {}
            // An answer for a text the caret has left says nothing about the one it is in.
            (Pending::SceneText(asked), Reply::Scene(SceneReply::TextStyle(style))) => {
                if asked.is_some() && asked == self.scene_text {
                    out.push(HostAction::SceneTextStyle(style));
                }
            }
            (Pending::SceneText(asked), Reply::Failed { .. }) => {
                if asked.is_some() && asked == self.scene_text {
                    out.push(HostAction::SceneTextStyle(None));
                }
            }
            (Pending::SceneLine(asked), reply) => {
                let view = match reply {
                    Reply::Scene(SceneReply::Line(view)) => view,
                    Reply::Failed { .. } => None,
                    _ => {
                        self.fail(&mut out, Fault::Decode);
                        return out;
                    }
                };
                // Of another connector that was selected before, nothing is told.
                let now = self.scene_line;
                if now.is_some_and(|now| (now.page, now.edge) == (asked.page, asked.edge)) {
                    out.push(HostAction::SceneLine {
                        rev: envelope.rev,
                        view,
                        is_last: now == Some(asked),
                    });
                }
                self.send_line(&mut out);
            }
            (Pending::SceneFace(family), Reply::Bytes { .. }) => {
                self.has_faces = true;
                out.push(HostAction::SceneFace(family));
            }
            // The text is typed in a font of the device then.
            (Pending::SceneFace(_) | Pending::SceneBoldFace(_), Reply::Failed { .. }) => {}
            (Pending::SceneBoldFace(family), Reply::Bytes { .. }) => {
                out.push(HostAction::SceneBoldFace(family));
            }
            (Pending::SceneRenderSlide(render), Reply::Frame(frame)) => {
                self.painting &= render.thumbnail;
                if self.ledger.admit(&frame).is_err() {
                    out.push(HostAction::Discard);
                    self.fail(&mut out, Fault::Transfer);
                } else {
                    // The view is another one once a different slide or size is shown, or
                    // the caret went into another text.
                    let current = envelope.rev == self.rev
                        && (render.thumbnail || envelope.view == self.view);
                    if current {
                        out.push(HostAction::DrawSlideFrame {
                            slide: render.slide,
                            thumbnail: render.thumbnail,
                            frame,
                        });
                    } else {
                        out.push(HostAction::Discard);
                        if render.thumbnail {
                            self.render_later(render);
                        }
                    }
                    if self.ledger.settle(frame.lease, current) {
                        let _ = self.send(&mut out, Request::Release(frame.lease), None, None);
                    }
                    if !render.thumbnail {
                        if current {
                            self.paint_dirty = false;
                            self.is_soft = frame.w.max(frame.h) < render.long_edge;
                            if self.is_soft && self.sharpened != Some((self.rev, self.view)) {
                                out.push(HostAction::Sharpen { ms: SHARPEN_MS });
                            }
                            self.text_is_drawn(&mut out);
                        } else {
                            self.schedule_paint(&mut out);
                        }
                    }
                }
            }
            (Pending::SceneRenderSlide(render), Reply::NeedPack(id)) => {
                self.painting &= render.thumbnail;
                self.want_pack(&mut out, id);
            }
            // The worker keeps two pictures at most, until they are given back. One more
            // is refused. When nothing else is on its way, a refusal is for good.
            (Pending::SceneRenderSlide(render), Reply::Failed { retryable, .. }) => {
                self.painting &= render.thumbnail;
                if !render.thumbnail && std::mem::take(&mut self.paint_dirty) {
                    self.schedule_paint(&mut out);
                } else if retryable && !render.again {
                    self.render_later(render);
                } else if !render.thumbnail {
                    self.text_is_not_drawn(&mut out);
                }
            }
            (Pending::SceneLosses { format, rtl }, Reply::Scene(SceneReply::Losses(losses))) => {
                if self.is_idle() {
                    self.asking = Some(format);
                    out.push(HostAction::SceneLosses { format, losses });
                } else {
                    // The file waits for the edits on their way, and they may lose more. It
                    // was asked for before the saves that wait already.
                    self.wait_to_save(format, Some(rtl), true);
                }
            }
            (Pending::SceneLosses { format, .. }, Reply::Failed { code, .. }) => {
                self.save_failed(&mut out, format, code);
                self.send_waiting_export(&mut out);
            }
            (Pending::Studio(StudioTopic::Letters), Reply::Bytes { len }) => {
                out.push(HostAction::StudioLetters { len });
            }
            (Pending::Studio(topic), Reply::Studio(view)) if topic != StudioTopic::Letters => {
                if topic == StudioTopic::Recipients {
                    self.recipients = self.offered.pop_front();
                }
                out.push(HostAction::Studio {
                    topic,
                    rev: envelope.rev,
                    view: Box::new(view),
                });
            }
            (Pending::Studio(topic), Reply::Failed { code, .. }) => {
                if topic == StudioTopic::Recipients {
                    // The worker goes on with the list it had, unless it was given that very
                    // one again and has none now.
                    let lost = self.offered.pop_front().zip(self.recipients.as_ref());
                    if lost.is_some_and(|((_, lost), (_, had))| Rc::ptr_eq(&lost, had)) {
                        self.recipients = None;
                    }
                }
                out.push(HostAction::StudioFailed { topic, code });
            }
            // A reply of the wrong kind for its request is a protocol violation.
            (pending, _) => {
                if let Pending::Export(format) | Pending::SceneLosses { format, .. } = pending {
                    self.save_failed(&mut out, format, WebErrorCode::BadFrame);
                }
                discard(&mut out);
                self.fail(&mut out, Fault::Decode);
            }
        }
        // The viewport and active slide can occupy both worker frame credits.
        // Send one preview after their releases, then advance on each reply.
        self.advance_sorter(&mut out);
        out
    }

    pub fn sorter_previews(&mut self, slides: Vec<u64>) -> Vec<HostAction> {
        self.sorter = slides.into();
        let mut out = Vec::new();
        self.advance_sorter(&mut out);
        out
    }

    fn advance_sorter(&mut self, out: &mut Vec<HostAction>) {
        let late = !self.late.is_empty() && self.is_idle();
        if (late || !self.sorter.is_empty())
            && self.visible
            && self.stage == Stage::Ready
            && !self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Paint(_) | Pending::SceneRenderSlide(_)))
            && !out
                .iter()
                .any(|action| matches!(action, HostAction::SceneDeck(_)))
        {
            if late {
                if let Some(render) = self.late.pop_front() {
                    self.render_slide(out, render);
                }
            } else if let Some(slide) = self.sorter.pop_front() {
                out.extend(self.scene_render_slide(slide, 180, true));
            }
        }
    }

    fn on_ready(&mut self, out: &mut Vec<HostAction>, request: u32, caps: Caps) {
        let plain = engine_release(self.engine, release_tag(WEB_RELEASE));
        let asked = if self.nosos_paragraphs_offered {
            paragraphs_tag(plain)
        } else {
            plain
        };
        if caps.engine != self.engine || caps.release != asked {
            // A skewed release never receives the document.
            return self.stop(out, EngineStatus::Stopped(WebErrorCode::BadVersion));
        }
        self.nosos_paragraphs_missing =
            self.engine == WebEngine::Nosos && !self.nosos_paragraphs_offered;
        if self.nosos_paragraphs_missing && self.has_set_paragraphs() {
            // It could not bring the document back, so it does not receive it. All edits are
            // kept for a worker that can.
            return self.stop(out, EngineStatus::Stopped(WebErrorCode::BadVersion));
        }
        self.caps = Some(caps);
        // The worker's claim never raises the shell's own credit limit.
        self.ledger =
            FrameLedger::new(caps.frame_credits.min(FRAME_CREDITS), MAX_FRAME_CACHE_BYTES);
        {
            let _guard = self.context(request, None).span().entered();
            tracing::info!(
                name: "worker.start",
                engine = self.engine.as_str(),
                generation = self.generation,
                mode = caps.pixel.as_str(),
                outcome = "ok",
                "worker ready"
            );
        }
        self.stage = Stage::Installing;
        self.want_pack(out, PackId::Base);
    }

    /// A part of the sharp picture. All parts are of the same revision and place, or none of
    /// them is shown.
    fn on_sharp(
        &mut self,
        out: &mut Vec<HostAction>,
        tile: Viewport,
        frame: FrameMeta,
        asked: (u32, u32, u32),
    ) {
        let fits = (frame.x, frame.y, frame.w, frame.h) == (tile.x, tile.y, tile.w, tile.h);
        if !fits || self.ledger.admit(&frame).is_err() {
            out.push(HostAction::Discard);
            return self.fail(out, Fault::Transfer);
        }
        self.sharp_asked = false;
        let current = self.is_at_rest() && asked == (self.rev, self.view, self.sharp_count);
        // With something left out it is no better than what is on screen.
        let shown = self.sharp.filter(|_| current && !frame.partial);
        let drawn = shown.is_some();
        if let Some(of) = shown {
            out.push(HostAction::DrawSharp {
                frame,
                dx: tile.x.saturating_sub(of.x),
                dy: tile.y.saturating_sub(of.y),
                last: self.sharp_tiles.is_empty(),
            });
            if self.sharp_tiles.is_empty() {
                self.sharp_shown = Some(self.pictures);
            }
        } else {
            out.push(HostAction::Discard);
            self.sharp_tiles.clear();
        }
        if self.ledger.settle(frame.lease, drawn) {
            let _ = self.send(out, Request::Release(frame.lease), None, None);
        }
        if drawn {
            self.next_sharp(out);
        } else if !current {
            self.rests(out);
        }
    }

    fn on_frame(
        &mut self,
        out: &mut Vec<HostAction>,
        tile: Viewport,
        frame: FrameMeta,
        rev: u32,
        view: u32,
    ) {
        self.painting = false;
        let matches_tile =
            frame.x == tile.x && frame.y == tile.y && frame.w == tile.w && frame.h == tile.h;
        if !matches_tile || self.ledger.admit(&frame).is_err() {
            out.push(HostAction::Discard);
            return self.fail(out, Fault::Transfer);
        }
        // Who types fast makes the next edit before a page is drawn. Text is shown as it
        // was one edit ago then, and drawn again: dropped, nothing would be seen until
        // the typing stops.
        let typing = self.engine == WebEngine::Nosos;
        // A drag is always ahead of its picture too.
        let ahead = !self.paint_dirty || self.trial.is_some() || self.landing;
        let current = self
            .viewport
            .filter(|_| view == self.view && (typing || rev == self.rev && ahead));
        match current {
            Some(viewport) => {
                // It takes the place of the sharp one.
                self.sharp_shown = None;
                self.usual_is_old = false;
                out.push(HostAction::Draw {
                    frame,
                    dx: frame.x.saturating_sub(viewport.x),
                    dy: frame.y.saturating_sub(viewport.y),
                });
            }
            None => out.push(HostAction::Discard),
        }
        if rev == self.rev && self.in_flight.is_none() && self.queued.is_empty() {
            // The long text is laid out and drawn.
            self.owed = 0;
        }
        if self.ledger.settle(frame.lease, current.is_some()) {
            let _ = self.send(out, Request::Release(frame.lease), None, None);
        }
        if current.is_none() || self.paint_dirty || rev != self.rev {
            self.tiles.clear();
            // Of a page that is only older there is a newer one after the edits that wait.
            if current.is_none() || self.paint_dirty || !self.hurries() {
                self.schedule_paint(out);
            }
        } else if !self.tiles.is_empty() {
            self.next_tile(out);
        } else {
            self.text_is_drawn(out);
            if !frame.partial {
                self.rests(out);
            }
        }
    }

    /// The page as it is now is drawn. A page asked for before the caret left a text was
    /// not current any more.
    fn text_is_drawn(&mut self, out: &mut Vec<HostAction>) {
        if self.text_left.is_some_and(|last| !self.is_waiting(last)) {
            self.text_left = None;
            out.push(HostAction::SceneTextDrawn);
        }
    }

    /// No picture with what was typed is on its way. One that comes after all, for a later
    /// edit or from a worker started again, is still told of.
    fn text_is_not_drawn(&self, out: &mut Vec<HostAction>) {
        if self.text_left.is_some() {
            out.push(HostAction::SceneTextNotDrawn);
        }
    }

    /// The edit is still queued or in flight.
    fn is_waiting(&self, edit: Option<[u8; 16]>) -> bool {
        let sent = self.in_flight.iter().map(|edit| &edit.op);
        sent.chain(&self.queued).any(|op| Some(op.id) == edit)
    }

    fn on_pdf_tile_frame(
        &mut self,
        out: &mut Vec<HostAction>,
        req: PdfTileRequest,
        frame: FrameMeta,
        rev: u32,
        view: u32,
    ) {
        self.pdf_in_flight = self.pdf_in_flight.saturating_sub(1);
        let matches_tile = frame.x == req.canvas_x
            && frame.y == req.canvas_y
            && frame.w == req.region.width
            && frame.h == req.region.height;
        if !matches_tile || self.ledger.admit(&frame).is_err() {
            out.push(HostAction::Discard);
            return self.fail(out, Fault::Transfer);
        }
        let current = view == self.view && rev == self.rev;
        if current {
            out.push(HostAction::DrawPdfTile {
                frame,
                dx: frame.x,
                dy: frame.y,
                key: req.key,
                region: req.region,
            });
            self.pdf_parts_ended(out, usize::from(!req.thumbnail), false);
        } else {
            out.push(HostAction::Discard);
            out.push(HostAction::PdfTileDiscarded);
        }
        if self.ledger.settle(frame.lease, current) {
            let _ = self.send(out, Request::Release(frame.lease), None, None);
        }
        self.pump_pdf_tiles(out);
    }
}
