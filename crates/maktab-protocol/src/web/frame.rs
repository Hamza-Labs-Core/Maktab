//! Browser-local worker protocol: one bounded binary header per `postMessage`, plus at
//! most one typed transferable attachment.
//!
//! The header is a versioned little-endian DTO with explicit tags, checked lengths,
//! validated enums and no trailing data. Bulk input, packs, exported bytes and frames
//! never travel inside the header: they cross as a separate owned `ArrayBuffer` or as
//! one `ImageBitmap`. No pointer into WASM memory ever crosses the boundary.
//!
//! This is not the 36-byte `maktab.collab.v1` frame, which remains an SDK concern.

pub use super::caret::{
    CaretAsk, CaretRequest, CaretView, CellAt, Motion, ParagraphFormat, ParagraphLook, SpanChange,
    SpanEdit, Trail, Unit,
};
use super::pack::{PackId, PackRef};
use super::patch::{Patch, Selection, TextPoint};
pub use super::pdf::{PdfEdit, PdfReply, PdfRequest};
use super::scene::Redrawn;
pub use super::scene::{SceneOp, SceneReply, SceneRequest};
pub use super::sheet::{GridEdit, SheetReply, SheetRequest};
pub use super::studio::{StudioAsk, StudioEdit, StudioView};
use super::{LocalFormat, WebEngine, WebErrorCode};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// Version of the browser-local worker protocol.
pub const PROTOCOL_VERSION: u16 = 1;

/// Hard cap on one encoded control header (256 KiB).
pub const MAX_HEADER_BYTES: usize = 256 * 1024;

/// Fixed envelope prefix: version, session, generation, request, revision and view.
pub const ENVELOPE_LEN: usize = 2 + 16 + 4 + 4 + 4 + 4;

/// Largest text payload carried inline by one command.
pub const MAX_COMMAND_TEXT_BYTES: usize = 192 * 1024;

/// Most text the document engine takes in one edit, and the longest paragraph it holds.
pub const MAX_PARAGRAPH_BYTES: usize = 128 * 1024;

/// Most text of a paragraph a caret comes with: the longest one, with its number or bullet.
pub const MAX_CARET_TEXT_BYTES: usize = MAX_PARAGRAPH_BYTES + 1024;

/// Release shared by the shell, every worker build and the staged manifest.
/// A mismatch stops the handshake before any input is transferred.
pub const WEB_RELEASE: &str = "0.2.0-s01-02";

/// Fixed-width release identifier carried by `Hello` and `Ready`.
pub const fn release_tag(release: &str) -> [u8; 32] {
    let bytes = release.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < bytes.len() && i < 32 {
        out[i] = bytes[i];
        i += 1;
    }
    out
}

/// What a shell that sets paragraphs adds to its release in `Hello`.
const PARAGRAPHS: &[u8] = b"+paragraphs";
const _: () = assert!(WEB_RELEASE.len() + PARAGRAPHS.len() <= 32);

/// What the shell and the worker of spreadsheets add to their release in `Hello`.
const RESULTS: &[u8] = b"+results";
const _: () = assert!(WEB_RELEASE.len() + RESULTS.len() <= 32);

/// A release as a Nosos shell offers it that sets paragraphs and reads what they are set to.
/// Both came without another release. A worker that knows them answers with the same tag, and
/// only then the look of paragraphs is sent. One that does not refuses the tag as a release it
/// is not, and is asked again with the plain one. A shell that says only the plain one is
/// answered as it always was.
pub const fn paragraphs_tag(release: [u8; 32]) -> [u8; 32] {
    with_suffix(release, PARAGRAPHS)
}

/// The release that this engine's shell offers and its worker takes.
///
/// A sheet's description says which results may be out of date. That came without another
/// release and made the description longer, so a Jadawel shell and a worker of which only one
/// knows it cannot read each other. Unlike with [`paragraphs_tag`] there is nothing to fall
/// back to: they refuse each other before any document is sent.
pub const fn engine_release(engine: WebEngine, release: [u8; 32]) -> [u8; 32] {
    match engine {
        WebEngine::Jadawel => with_suffix(release, RESULTS),
        _ => release,
    }
}

const fn with_suffix(release: [u8; 32], suffix: &[u8]) -> [u8; 32] {
    let mut out = release;
    let mut at = 0;
    while at < out.len() && out[at] != 0 {
        at += 1;
    }
    let mut i = 0;
    while i < suffix.len() && at + i < out.len() {
        out[at + i] = suffix[i];
        i += 1;
    }
    out
}

/// How a frame's pixels cross from the worker to the shell.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PixelMode {
    /// One transferred `ImageBitmap`.
    Bitmap,
    /// One transferred tight straight-alpha RGBA8 `ArrayBuffer`.
    StraightRgba8,
}

impl PixelMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bitmap => "bitmap",
            Self::StraightRgba8 => "straight_rgba8",
        }
    }
}

/// Replace a byte range of one text block. Offsets are UTF-8 bytes on char boundaries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextEdit {
    pub block: u32,
    pub start: u32,
    pub end: u32,
    pub text: String,
}

/// Set the input of one cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SheetEdit {
    pub sheet: u32,
    pub row: u32,
    pub col: u32,
    pub input: String,
}

/// Move one scene node. The identifier stays a full 64-bit value on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneEdit {
    pub node: u64,
    pub dx: i32,
    pub dy: i32,
}

/// One character-format switch: leave it, turn it off or turn it on.
pub type Toggle = Option<bool>;

/// Character formatting applied over a range. Unset switches are left as they are.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FormatPatch {
    pub bold: Toggle,
    pub italic: Toggle,
    pub underline: Toggle,
}

impl FormatPatch {
    pub const fn is_empty(&self) -> bool {
        self.bold.is_none() && self.italic.is_none() && self.underline.is_none()
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        for toggle in [self.bold, self.italic, self.underline] {
            w.u8(match toggle {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            });
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            bold: read_toggle(r)?,
            italic: read_toggle(r)?,
            underline: read_toggle(r)?,
        })
    }
}

/// Structural edits of a paragraph document. Offsets are UTF-8 bytes of one body
/// paragraph and fall on grapheme cluster boundaries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocEdit {
    /// End the paragraph at `offset` and start a new one with the rest.
    Split {
        block: u32,
        offset: u32,
    },
    /// Join the paragraph with the one before it.
    MergePrevious {
        block: u32,
    },
    Format {
        block: u32,
        start: u32,
        end: u32,
        patch: FormatPatch,
    },
    Undo,
    Redo,
    /// Put a paragraph in a list at a level from 0 to [`MAX_LIST_LEVEL`], or take it
    /// out of its list with `None`. Only a paragraph already in a list changes level.
    List {
        block: u32,
        level: Option<u8>,
    },
    /// Delete text nobody selected, as Backspace and Ctrl+Backspace do. A picture or a
    /// text box that stands in it stays.
    Erase {
        block: u32,
        start: u32,
        end: u32,
    },
    /// Add a row under the last one of a table.
    AddRow {
        block: u32,
    },
}

/// Most letters typed one by one that go as one edit. Longer text was not typed.
pub const MAX_TYPED_RUN_BYTES: usize = 256;

/// Text typed at the caret.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Typed {
    pub edit: TextEdit,
    /// The edit may join the undo step of the one before it, when both insert letters
    /// right after the other. Letters of one word that waited together come as one edit.
    pub join: bool,
    /// Bold, italic or underline switched at the caret before typing, as Word keeps
    /// them for the next typed text. Unset switches follow the text before.
    pub format: FormatPatch,
}

/// Deepest list level a paragraph can be indented to, as in Word.
pub const MAX_LIST_LEVEL: u8 = 8;

/// Character formatting of a stretch of a paragraph, as bits.
pub mod marks {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const UNDERLINE: u8 = 4;
    /// A list marker the reader drew, such as a bullet: not text the user wrote.
    pub const MARKER: u8 = 8;
    /// Text the engine takes away in its own way: the mark of a note, which goes as a
    /// whole, or text a tracked change deleted already, which stays.
    pub const OBJECT: u8 = 32;
    /// Text of a form field. Enter starts no paragraph there.
    pub const FIELD: u8 = 64;
    pub const ALL: u8 = BOLD | ITALIC | UNDERLINE | MARKER | OBJECT | FIELD;
}

/// A stretch of a paragraph with one set of [`marks`], ending at byte `end`. The
/// stretches of a caret follow each other from the start of its text to its end.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarkRun {
    pub end: u32,
    pub marks: u8,
}

/// Commands are grouped under the family of the active engine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Text(TextEdit),
    /// Paragraph structure, formatting and history of a text engine.
    Doc(DocEdit),
    /// Typing at the caret, with the format set for the next typed text.
    Type(Typed),
    /// A change of a stretch of text that can begin and end in different paragraphs.
    Span(SpanEdit),
    /// One of the four above in a cell of a table. Its blocks are the cell's paragraphs.
    Within(CellAt, Box<Command>),
    /// One of the five above, with what was selected when it was made: taking it back
    /// selects that again. In a cell the blocks are the cell's paragraphs.
    Over(Selection, Box<Command>),
    Pdf(PdfEdit),
    Sheet(SheetEdit),
    Scene(SceneEdit),
    /// Journaled Jadawel grid operations carrying validated civil dates (wire tag `7`).
    Grid(GridEdit),
    /// Rich Rosoom/Shara2e7 scene mutations (`S01-06`), using fresh wire tag 40.
    SceneOp(SceneOp),
    /// A change made in a side panel (wire tag `41`).
    Studio(StudioEdit),
}

/// Command family accepted by an engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandFamily {
    Text,
    Pdf,
    Sheet,
    Scene,
}

impl CommandFamily {
    pub const fn of_engine(engine: WebEngine) -> Self {
        match engine {
            WebEngine::Nosos => Self::Text,
            WebEngine::Wathaeq => Self::Pdf,
            WebEngine::Jadawel => Self::Sheet,
            WebEngine::Rosoom | WebEngine::Shara2e7 => Self::Scene,
        }
    }
}

impl Command {
    /// Bytes of text it puts in. A long text takes an engine longer.
    pub fn text_bytes(&self) -> usize {
        match self {
            Self::Pdf(PdfEdit::ImportXfdf(data)) => data.len(),
            Self::Studio(StudioEdit::PagesAppend { bytes, .. }) => bytes.len(),
            Self::Text(edit) | Self::Type(Typed { edit, .. }) => edit.text.len(),
            Self::Span(SpanEdit {
                change: SpanChange::Replace(text) | SpanChange::More(text),
                ..
            }) => text.len(),
            Self::Within(_, command) | Self::Over(_, command) => command.text_bytes(),
            _ => 0,
        }
    }

    /// Whether it can be done inside a cell of a table.
    pub const fn fits_in_cell(&self) -> bool {
        match self {
            Self::Text(_) | Self::Type(_) | Self::Span(_) => true,
            Self::Doc(edit) => {
                !matches!(edit, DocEdit::Undo | DocEdit::Redo | DocEdit::AddRow { .. })
            }
            _ => false,
        }
    }

    pub const fn family(&self) -> CommandFamily {
        match self {
            Self::Text(_)
            | Self::Doc(_)
            | Self::Type(_)
            | Self::Span(_)
            | Self::Within(..)
            | Self::Over(..) => CommandFamily::Text,
            Self::Pdf(_) => CommandFamily::Pdf,
            Self::Sheet(_) | Self::Grid(_) => CommandFamily::Sheet,
            Self::Scene(_) | Self::SceneOp(_) => CommandFamily::Scene,
            Self::Studio(edit) => CommandFamily::of_engine(edit.engine()),
        }
    }
}

/// One idempotent mutation. A reused identifier with different content is a conflict.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Op {
    pub id: [u8; 16],
    pub command: Command,
}

impl Op {
    /// Canonical encoding, as carried by `Apply` and kept in the acknowledged journal.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::new();
        write_op(&mut w, self);
        w.0
    }

    /// Read back an operation written by [`Op::to_bytes`]. Anything else, or bytes
    /// left over, is refused.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WebErrorCode> {
        let mut r = Reader::new(bytes);
        let op = read_op(&mut r)?;
        r.finish()?;
        Ok(op)
    }

    /// Bytes this operation occupies in the acknowledged journal.
    pub fn journal_bytes(&self) -> usize {
        self.to_bytes().len()
    }
}

/// Requested surface in physical pixels. `scale` is 16.16 fixed point so adjacent
/// fractional zoom values cannot alias.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Viewport {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub scale: u32,
    pub font_epoch: u32,
}

impl Viewport {
    pub const UNIT_SCALE: u32 = 1 << 16;

    /// Pixel count, or `Limit` when the dimensions are empty or overflow.
    pub fn pixels(&self) -> Result<u32, WebErrorCode> {
        checked_rgba_len(self.w, self.h).map(|len| len / 4)
    }
}

/// A point of the document, in CSS pixels at scale one: the same units as
/// [`Viewport::x`] and [`Viewport::y`] divided by the viewport's scale, measured from
/// the top left of the first page with pages stacked downwards. It does not move
/// with the scroll position or the device pixel ratio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Where a caret is, with the paragraph it is in. Positions are CSS pixels of the
/// whole document at scale 1, so the shell subtracts its own scroll offset. A caret
/// is geometry of one revision: the shell drops it when the document changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Caret {
    /// The requested point, moved onto a grapheme cluster boundary.
    pub point: TextPoint,
    pub rtl: bool,
    /// The whole paragraph. A longer paragraph is not edited in place.
    pub text: String,
    /// Left, top, width and height of the paragraph's lines.
    pub bounds: [i32; 4],
    /// Left, top, width and height of the caret.
    pub caret: [i32; 4],
    /// Blocks in the document now. Edits change it, so it travels with the caret.
    pub blocks: u32,
    /// Character formatting of the paragraph, stretch by stretch. Empty when the
    /// engine does not say.
    pub runs: Vec<MarkRun>,
    /// The list level of the paragraph, when it is a list item.
    pub list: Option<u8>,
}

impl Caret {
    pub(crate) fn write(&self, w: &mut Writer) {
        self.point.write(w);
        w.bool(self.rtl);
        w.str(&self.text);
        write_rect(w, &self.bounds);
        write_rect(w, &self.caret);
        w.u32(self.blocks);
        w.u8(self.list.unwrap_or(0xFF));
        w.u32(u32::try_from(self.runs.len()).unwrap_or(u32::MAX));
        for run in &self.runs {
            w.u32(run.end);
            w.u8(run.marks);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let point = TextPoint::read(r)?;
        let rtl = r.bool()?;
        let text = r.string(MAX_CARET_TEXT_BYTES)?;
        // The caret sits on a character of the text it came with.
        if !text.is_char_boundary(point.byte as usize) {
            return Err(WebErrorCode::BadFrame);
        }
        let bounds = read_rect(r)?;
        let caret = read_rect(r)?;
        let blocks = r.u32()?;
        let list = match r.u8()? {
            0xFF => None,
            level if level <= MAX_LIST_LEVEL => Some(level),
            _ => return Err(WebErrorCode::BadFrame),
        };
        let runs = read_mark_runs(r, &text)?;
        Ok(Self {
            point,
            rtl,
            text,
            bounds,
            caret,
            blocks,
            runs,
            list,
        })
    }
}

/// Bounded page of semantic nodes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Window {
    pub start: u32,
    pub len: u32,
}

/// Capabilities the worker reports after probing its own realm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caps {
    pub engine: WebEngine,
    pub release: [u8; 32],
    pub pixel: PixelMode,
    pub frame_credits: u8,
    pub max_surface_px: u32,
}

/// Result of opening or creating a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Meta {
    pub format: LocalFormat,
    pub blocks: u32,
    pub editable: bool,
    pub rtl: bool,
    /// How wide the widest page is, where text starts and ends on it, and how many pixels the
    /// largest page has, all at the scale 1. Zeros where the engine has no pages of text.
    pub across: [u32; 4],
    /// Opaque canonical state fingerprint. Local only, never logged.
    pub fingerprint: [u8; 32],
}

/// Describes the single frame attachment that accompanies a `Frame` reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameMeta {
    pub lease: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub stride: u32,
    pub partial: bool,
    pub mode: PixelMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Hello {
        engine: WebEngine,
        release: [u8; 32],
        bitmap: bool,
    },
    Install(PackRef),
    Open {
        format: LocalFormat,
        len: u32,
    },
    New {
        rtl: bool,
    },
    /// A blank document of a given format, where the engine can write that format.
    Create {
        format: LocalFormat,
        rtl: bool,
    },
    /// Geometry and paragraph text for a caret position.
    Locate(TextPoint),
    Apply(Op),
    Paint(Viewport),
    Hit(Point),
    Describe(Window),
    Export(LocalFormat),
    Cancel(u32),
    Release(u32),
    Close,
    Pdf(PdfRequest),
    /// Jadawel spreadsheet inspection, viewport sync, hit-testing and delimited export (wire tag `16`).
    Sheet(SheetRequest),
    /// Where the caret and the selection are after a press or a key (wire tag `17`).
    Caret(CaretRequest),
    /// Rosoom/Shara2e7 inspect, hit-test, and bounded slide/page render requests (tag 40).
    Scene(SceneRequest),
    /// What a side panel wants to know (wire tag `41`).
    Studio(StudioAsk),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reply {
    Ready(Caps),
    Installed(PackId),
    Opened(Meta),
    NeedPack(PackId),
    Applied {
        id: [u8; 16],
        next: u32,
        patch: Patch,
    },
    Frame(FrameMeta),
    Selection(Selection),
    Semantics(Patch),
    Caret(Caret),
    /// The caret with what is selected (wire tag `15`).
    View(Box<CaretView>),
    Bytes {
        len: u32,
    },
    Failed {
        code: WebErrorCode,
        retryable: bool,
    },
    Closed,
    Pdf(PdfReply),
    /// Jadawel spreadsheet reply (wire tag `14`).
    Sheet(SheetReply),
    /// Rosoom/Shara2e7 inspect and hit-test replies (tag 40).
    Scene(SceneReply),
    /// What a side panel shows (wire tag `41`).
    Studio(StudioView),
}

/// The typed transferable that accompanies one header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attachment {
    None,
    /// An owned `ArrayBuffer` of exactly this many bytes.
    Bytes(u32),
    /// One `ImageBitmap`.
    Bitmap,
}

impl Request {
    /// Attachment this request must carry. Anything else is rejected before mutation.
    pub const fn expected_attachment(&self) -> Attachment {
        match self {
            Self::Install(pack) => Attachment::Bytes(pack.br_len),
            Self::Open { len, .. } => Attachment::Bytes(*len),
            Self::Studio(ask) => ask.attachment(),
            _ => Attachment::None,
        }
    }

    /// Stable, allowlisted name for telemetry.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "hello",
            Self::Install(_) => "install",
            Self::Open { .. } => "open",
            Self::New { .. } | Self::Create { .. } => "new",
            Self::Locate(_) | Self::Caret(_) => "hit",
            Self::Apply(_) => "apply",
            Self::Paint(_) => "paint",
            Self::Hit(_) => "hit",
            Self::Describe(_) => "describe",
            Self::Export(_) => "export",
            Self::Cancel(_) => "cancel",
            Self::Release(_) => "release",
            Self::Close => "close",
            Self::Pdf(_) => "pdf",
            Self::Sheet(_) => "sheet",
            Self::Scene(_) => "scene",
            Self::Studio(_) => "studio",
        }
    }
}

impl Reply {
    /// Attachment this reply must carry.
    pub fn expected_attachment(&self) -> Attachment {
        match self {
            Self::Frame(frame)
            | Self::Scene(SceneReply::Redrawn(Some(Redrawn {
                frame: Some(frame), ..
            }))) => match frame.mode {
                PixelMode::Bitmap => Attachment::Bitmap,
                PixelMode::StraightRgba8 => Attachment::Bytes(frame.stride.saturating_mul(frame.h)),
            },
            Self::Bytes { len } => Attachment::Bytes(*len),
            _ => Attachment::None,
        }
    }
}

/// Reject a missing, unexpected or wrongly sized attachment.
pub fn check_attachment(expected: Attachment, actual: Attachment) -> Result<(), WebErrorCode> {
    if expected == actual {
        Ok(())
    } else {
        Err(WebErrorCode::BadFrame)
    }
}

/// Checked `w * h * 4` for a tight RGBA8 surface.
pub fn checked_rgba_len(w: u32, h: u32) -> Result<u32, WebErrorCode> {
    if w == 0 || h == 0 {
        return Err(WebErrorCode::Limit);
    }
    w.checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or(WebErrorCode::Limit)
}

/// Routing fields shared by every request and reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Envelope<T> {
    pub v: u16,
    pub session: [u8; 16],
    pub generation: u32,
    pub request: u32,
    pub rev: u32,
    pub view: u32,
    pub body: T,
}

/// Envelope prefix recovered from a header whose body may be invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvelopeHead {
    pub v: u16,
    pub session: [u8; 16],
    pub generation: u32,
    pub request: u32,
    pub rev: u32,
    pub view: u32,
}

impl EnvelopeHead {
    /// Best-effort prefix read used only to address a `Failed` reply.
    pub fn peek(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < ENVELOPE_LEN || bytes.len() > MAX_HEADER_BYTES {
            return None;
        }
        let mut r = Reader::new(bytes);
        Some(Self {
            v: r.u16().ok()?,
            session: r.array().ok()?,
            generation: r.u32().ok()?,
            request: r.u32().ok()?,
            rev: r.u32().ok()?,
            view: r.u32().ok()?,
        })
    }

    pub fn with<T>(self, body: T) -> Envelope<T> {
        Envelope {
            v: PROTOCOL_VERSION,
            session: self.session,
            generation: self.generation,
            request: self.request,
            rev: self.rev,
            view: self.view,
            body,
        }
    }
}

/// A body that can be framed inside an [`Envelope`].
pub trait WireBody: Sized {
    fn write(&self, w: &mut Writer);
    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode>;
}

impl<T: WireBody> Envelope<T> {
    pub fn head(&self) -> EnvelopeHead {
        EnvelopeHead {
            v: self.v,
            session: self.session,
            generation: self.generation,
            request: self.request,
            rev: self.rev,
            view: self.view,
        }
    }

    /// Encode, refusing any header above the 256 KiB control cap.
    pub fn encode(&self) -> Result<Vec<u8>, WebErrorCode> {
        let mut w = Writer::new();
        w.u16(self.v);
        w.raw(&self.session);
        w.u32(self.generation);
        w.u32(self.request);
        w.u32(self.rev);
        w.u32(self.view);
        self.body.write(&mut w);
        if w.0.len() > MAX_HEADER_BYTES {
            return Err(WebErrorCode::Limit);
        }
        Ok(w.0)
    }

    /// Decode a complete header. Truncation, unknown tags, invalid enums, oversized
    /// lengths and trailing bytes all fail without partial results.
    pub fn decode(bytes: &[u8]) -> Result<Self, WebErrorCode> {
        if bytes.len() > MAX_HEADER_BYTES {
            return Err(WebErrorCode::Limit);
        }
        let mut r = Reader::new(bytes);
        let v = r.u16()?;
        if v != PROTOCOL_VERSION {
            return Err(WebErrorCode::BadVersion);
        }
        let envelope = Self {
            v,
            session: r.array()?,
            generation: r.u32()?,
            request: r.u32()?,
            rev: r.u32()?,
            view: r.u32()?,
            body: T::read(&mut r)?,
        };
        r.finish()?;
        Ok(envelope)
    }
}

/// Append-only little-endian encoder.
#[derive(Default)]
pub struct Writer(pub(crate) Vec<u8>);

impl Writer {
    pub fn new() -> Self {
        Self(Vec::new())
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn raw(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    /// Length-prefixed UTF-8. Lengths above `u32::MAX` cannot be produced by callers
    /// because the header cap is enforced on the final buffer.
    pub fn str(&mut self, v: &str) {
        self.u32(v.len() as u32);
        self.raw(v.as_bytes());
    }
}

/// Bounds-checked little-endian decoder.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], WebErrorCode> {
        let end = self.pos.checked_add(n).ok_or(WebErrorCode::BadFrame)?;
        let slice = self.buf.get(self.pos..end).ok_or(WebErrorCode::BadFrame)?;
        self.pos = end;
        Ok(slice)
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], WebErrorCode> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
    pub fn u8(&mut self) -> Result<u8, WebErrorCode> {
        Ok(self.take(1)?[0])
    }
    pub fn bool(&mut self) -> Result<bool, WebErrorCode> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
    pub fn u16(&mut self) -> Result<u16, WebErrorCode> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub fn i16(&mut self) -> Result<i16, WebErrorCode> {
        Ok(i16::from_le_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32, WebErrorCode> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32, WebErrorCode> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub fn u64(&mut self) -> Result<u64, WebErrorCode> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    pub fn string(&mut self, max: usize) -> Result<String, WebErrorCode> {
        let len = self.u32()? as usize;
        if len > max {
            return Err(WebErrorCode::Limit);
        }
        let bytes = self.take(len)?;
        core::str::from_utf8(bytes)
            .map(String::from)
            .map_err(|_| WebErrorCode::BadFrame)
    }
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    pub fn finish(&self) -> Result<(), WebErrorCode> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(WebErrorCode::BadFrame)
        }
    }
}

pub(crate) const fn engine_tag(engine: WebEngine) -> u8 {
    match engine {
        WebEngine::Nosos => 1,
        WebEngine::Wathaeq => 2,
        WebEngine::Jadawel => 3,
        WebEngine::Rosoom => 4,
        WebEngine::Shara2e7 => 5,
    }
}

pub(crate) fn engine_from(tag: u8) -> Result<WebEngine, WebErrorCode> {
    Ok(match tag {
        1 => WebEngine::Nosos,
        2 => WebEngine::Wathaeq,
        3 => WebEngine::Jadawel,
        4 => WebEngine::Rosoom,
        5 => WebEngine::Shara2e7,
        _ => return Err(WebErrorCode::BadFrame),
    })
}

const FORMATS: [LocalFormat; 17] = [
    LocalFormat::Pdf,
    LocalFormat::Docx,
    LocalFormat::Odt,
    LocalFormat::Xlsx,
    LocalFormat::Ods,
    LocalFormat::Csv,
    LocalFormat::Pptx,
    LocalFormat::Odp,
    LocalFormat::Svg,
    LocalFormat::MaktabDiagram,
    LocalFormat::PlainText,
    LocalFormat::Markdown,
    LocalFormat::Tsv,
    LocalFormat::Odg,
    LocalFormat::Fodg,
    LocalFormat::Xfdf,
    LocalFormat::Vsdx,
];

pub(crate) fn format_tag_pub(format: LocalFormat) -> u8 {
    format_tag(format)
}

pub(crate) fn format_from_pub(tag: u8) -> Result<LocalFormat, WebErrorCode> {
    format_from(tag)
}

pub(crate) fn format_tag(format: LocalFormat) -> u8 {
    if format == LocalFormat::Drawio {
        return 40;
    }
    FORMATS
        .iter()
        .position(|f| *f == format)
        .map_or(0, |i| i as u8 + 1)
}

pub(crate) fn format_from(tag: u8) -> Result<LocalFormat, WebErrorCode> {
    if tag == 40 {
        return Ok(LocalFormat::Drawio);
    }
    (tag as usize)
        .checked_sub(1)
        .and_then(|i| FORMATS.get(i))
        .copied()
        .ok_or(WebErrorCode::BadFrame)
}

const CODES: [WebErrorCode; 20] = [
    WebErrorCode::BadVersion,
    WebErrorCode::BadFrame,
    WebErrorCode::CorruptPack,
    WebErrorCode::MissingFont,
    WebErrorCode::Unsupported,
    WebErrorCode::Limit,
    WebErrorCode::Permission,
    WebErrorCode::Conflict,
    WebErrorCode::UnsafeExport,
    WebErrorCode::Trap,
    WebErrorCode::TimedOut,
    WebErrorCode::Cancelled,
    WebErrorCode::MergeSize,
    WebErrorCode::Unchanged,
    WebErrorCode::InputSpill,
    WebErrorCode::MoveResults,
    WebErrorCode::ResultsUnclear,
    WebErrorCode::MoveHeader,
    WebErrorCode::TableHeader,
    WebErrorCode::TableHidden,
];

fn code_tag(code: WebErrorCode) -> u8 {
    CODES
        .iter()
        .position(|c| *c == code)
        .map_or(0, |i| i as u8 + 1)
}

fn code_from(tag: u8) -> Result<WebErrorCode, WebErrorCode> {
    (tag as usize)
        .checked_sub(1)
        .and_then(|i| CODES.get(i))
        .copied()
        .ok_or(WebErrorCode::BadFrame)
}

const fn pixel_tag(mode: PixelMode) -> u8 {
    match mode {
        PixelMode::Bitmap => 1,
        PixelMode::StraightRgba8 => 2,
    }
}

fn pixel_from(tag: u8) -> Result<PixelMode, WebErrorCode> {
    match tag {
        1 => Ok(PixelMode::Bitmap),
        2 => Ok(PixelMode::StraightRgba8),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn write_op(w: &mut Writer, op: &Op) {
    w.raw(&op.id);
    write_command(w, &op.command);
}

fn write_command(w: &mut Writer, command: &Command) {
    match command {
        Command::Text(edit) | Command::Type(Typed { edit, .. }) => {
            w.u8(if matches!(command, Command::Type(_)) {
                6
            } else {
                1
            });
            w.u32(edit.block);
            w.u32(edit.start);
            w.u32(edit.end);
            w.str(&edit.text);
            if let Command::Type(typed) = command {
                w.bool(typed.join);
                typed.format.write(w);
            }
        }
        Command::Pdf(edit) => {
            w.u8(2);
            edit.write(w);
        }
        Command::Sheet(edit) => {
            w.u8(3);
            w.u32(edit.sheet);
            w.u32(edit.row);
            w.u32(edit.col);
            w.str(&edit.input);
        }
        Command::Scene(edit) => {
            w.u8(4);
            w.u64(edit.node);
            w.i32(edit.dx);
            w.i32(edit.dy);
        }
        Command::SceneOp(edit) => {
            w.u8(40);
            edit.write(w);
        }
        Command::Studio(edit) => {
            w.u8(41);
            edit.write(w);
        }
        Command::Doc(edit) => {
            w.u8(5);
            match edit {
                DocEdit::Split { block, offset } => {
                    w.u8(1);
                    w.u32(*block);
                    w.u32(*offset);
                }
                DocEdit::MergePrevious { block } => {
                    w.u8(2);
                    w.u32(*block);
                }
                DocEdit::Format {
                    block,
                    start,
                    end,
                    patch,
                } => {
                    w.u8(3);
                    w.u32(*block);
                    w.u32(*start);
                    w.u32(*end);
                    patch.write(w);
                }
                DocEdit::Undo => w.u8(4),
                DocEdit::Redo => w.u8(5),
                DocEdit::List { block, level } => {
                    w.u8(6);
                    w.u32(*block);
                    w.u8(level.unwrap_or(0xFF));
                }
                DocEdit::Erase { block, start, end } => {
                    w.u8(7);
                    w.u32(*block);
                    w.u32(*start);
                    w.u32(*end);
                }
                DocEdit::AddRow { block } => {
                    w.u8(8);
                    w.u32(*block);
                }
            }
        }
        Command::Span(edit) => {
            w.u8(8);
            edit.write(w);
        }
        Command::Within(cell, command) => {
            w.u8(9);
            cell.write(w);
            write_command(w, command);
        }
        Command::Over(selection, command) => {
            w.u8(10);
            selection.write(w);
            write_command(w, command);
        }
        Command::Grid(edit) => {
            w.u8(7);
            edit.write(w);
        }
    }
}

/// Stretches that follow each other to the end of `text`, each ending on a
/// character, with known marks only.
fn read_mark_runs(r: &mut Reader<'_>, text: &str) -> Result<Vec<MarkRun>, WebErrorCode> {
    let count = r.u32()? as usize;
    // At most one stretch per byte, and one for an empty paragraph.
    if count > text.len().max(1) {
        return Err(WebErrorCode::BadFrame);
    }
    let mut runs = Vec::with_capacity(count);
    let mut last: Option<u32> = None;
    for _ in 0..count {
        let run = MarkRun {
            end: r.u32()?,
            marks: r.u8()?,
        };
        let end = run.end as usize;
        if last.is_some_and(|last| run.end <= last)
            || end > text.len()
            || !text.is_char_boundary(end)
            || run.marks & !marks::ALL != 0
        {
            return Err(WebErrorCode::BadFrame);
        }
        last = Some(run.end);
        runs.push(run);
    }
    if last.is_some_and(|last| last as usize != text.len()) {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(runs)
}

fn read_toggle(r: &mut Reader<'_>) -> Result<Toggle, WebErrorCode> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(false)),
        2 => Ok(Some(true)),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn read_doc_edit(r: &mut Reader<'_>) -> Result<DocEdit, WebErrorCode> {
    Ok(match r.u8()? {
        1 => DocEdit::Split {
            block: r.u32()?,
            offset: r.u32()?,
        },
        2 => DocEdit::MergePrevious { block: r.u32()? },
        3 => {
            let block = r.u32()?;
            let start = r.u32()?;
            let end = r.u32()?;
            let patch = FormatPatch::read(r)?;
            // A format that changes nothing, or runs backwards, is not canonical.
            if end < start || patch.is_empty() {
                return Err(WebErrorCode::BadFrame);
            }
            DocEdit::Format {
                block,
                start,
                end,
                patch,
            }
        }
        4 => DocEdit::Undo,
        5 => DocEdit::Redo,
        6 => {
            let block = r.u32()?;
            let level = match r.u8()? {
                0xFF => None,
                level if level <= MAX_LIST_LEVEL => Some(level),
                _ => return Err(WebErrorCode::BadFrame),
            };
            DocEdit::List { block, level }
        }
        7 => {
            let (block, start, end) = (r.u32()?, r.u32()?, r.u32()?);
            // Nothing to delete is not an edit.
            if end <= start {
                return Err(WebErrorCode::BadFrame);
            }
            DocEdit::Erase { block, start, end }
        }
        8 => DocEdit::AddRow { block: r.u32()? },
        _ => return Err(WebErrorCode::BadFrame),
    })
}

pub(crate) fn write_rect(w: &mut Writer, rect: &[i32; 4]) {
    for value in rect {
        w.i32(*value);
    }
}

pub(crate) fn read_rect(r: &mut Reader<'_>) -> Result<[i32; 4], WebErrorCode> {
    let rect = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
    // A width or a height is never negative.
    if rect[2] < 0 || rect[3] < 0 {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(rect)
}

fn read_op(r: &mut Reader<'_>) -> Result<Op, WebErrorCode> {
    let id = r.array()?;
    let command = match r.u8()? {
        10 => {
            let selection = Selection::read(r)?;
            let tag = r.u8()?;
            let command = read_placed(r, tag)?;
            let edits = match &command {
                Command::Within(..) => true,
                other => other.fits_in_cell(),
            };
            // Undo and what adds a row are made from no selection, and neither is one
            // that is empty worth telling.
            let (a, b) = (selection.anchor, selection.focus);
            if !edits || (a.block, a.byte) == (b.block, b.byte) {
                return Err(WebErrorCode::BadFrame);
            }
            Command::Over(selection, Box::new(command))
        }
        tag => read_placed(r, tag)?,
    };
    Ok(Op { id, command })
}

/// A command, or one in a cell of a table.
fn read_placed(r: &mut Reader<'_>, tag: u8) -> Result<Command, WebErrorCode> {
    if tag != 9 {
        return read_command(r, tag);
    }
    let cell = CellAt::read(r)?;
    let tag = r.u8()?;
    // A cell inside a cell cannot be told, so this never nests.
    let command = read_command(r, tag)?;
    if !command.fits_in_cell() {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(Command::Within(cell, Box::new(command)))
}

fn read_command(r: &mut Reader<'_>, tag: u8) -> Result<Command, WebErrorCode> {
    Ok(match tag {
        tag @ (1 | 6) => {
            let block = r.u32()?;
            let start = r.u32()?;
            let end = r.u32()?;
            if end < start {
                return Err(WebErrorCode::BadFrame);
            }
            let edit = TextEdit {
                block,
                start,
                end,
                text: r.string(MAX_COMMAND_TEXT_BYTES)?,
            };
            if tag == 6 {
                Command::Type(Typed {
                    edit,
                    join: r.bool()?,
                    format: FormatPatch::read(r)?,
                })
            } else {
                Command::Text(edit)
            }
        }
        2 => Command::Pdf(PdfEdit::read(r)?),
        3 => Command::Sheet(SheetEdit {
            sheet: r.u32()?,
            row: r.u32()?,
            col: r.u32()?,
            input: r.string(MAX_COMMAND_TEXT_BYTES)?,
        }),
        4 => Command::Scene(SceneEdit {
            node: r.u64()?,
            dx: r.i32()?,
            dy: r.i32()?,
        }),
        5 => Command::Doc(read_doc_edit(r)?),
        7 => Command::Grid(GridEdit::read(r)?),
        8 => Command::Span(SpanEdit::read(r, MAX_COMMAND_TEXT_BYTES)?),
        40 => Command::SceneOp(SceneOp::read(r)?),
        41 => Command::Studio(StudioEdit::read(r)?),
        _ => return Err(WebErrorCode::BadFrame),
    })
}

pub(crate) fn write_frame(w: &mut Writer, frame: &FrameMeta) {
    w.u32(frame.lease);
    w.i32(frame.x);
    w.i32(frame.y);
    w.u32(frame.w);
    w.u32(frame.h);
    w.u32(frame.stride);
    w.bool(frame.partial);
    w.u8(pixel_tag(frame.mode));
}

pub(crate) fn read_frame(r: &mut Reader<'_>) -> Result<FrameMeta, WebErrorCode> {
    let frame = FrameMeta {
        lease: r.u32()?,
        x: r.i32()?,
        y: r.i32()?,
        w: r.u32()?,
        h: r.u32()?,
        stride: r.u32()?,
        partial: r.bool()?,
        mode: pixel_from(r.u8()?)?,
    };
    // Frames are always tight: a stride that disagrees with the width
    // would let a consumer read outside the transferred buffer.
    let tight = checked_rgba_len(frame.w, frame.h)? / frame.h;
    if frame.stride != tight {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(frame)
}

pub(crate) fn write_viewport(w: &mut Writer, view: &Viewport) {
    w.i32(view.x);
    w.i32(view.y);
    w.u32(view.w);
    w.u32(view.h);
    w.u32(view.scale);
    w.u32(view.font_epoch);
}

pub(crate) fn read_viewport(r: &mut Reader<'_>) -> Result<Viewport, WebErrorCode> {
    let view = Viewport {
        x: r.i32()?,
        y: r.i32()?,
        w: r.u32()?,
        h: r.u32()?,
        scale: r.u32()?,
        font_epoch: r.u32()?,
    };
    if view.scale == 0 {
        return Err(WebErrorCode::BadFrame);
    }
    checked_rgba_len(view.w, view.h)?;
    Ok(view)
}

impl WireBody for Request {
    fn write(&self, w: &mut Writer) {
        match self {
            Self::Hello {
                engine,
                release,
                bitmap,
            } => {
                w.u8(1);
                w.u8(engine_tag(*engine));
                w.raw(release);
                w.bool(*bitmap);
            }
            Self::Install(pack) => {
                w.u8(2);
                pack.write(w);
            }
            Self::Open { format, len } => {
                w.u8(3);
                w.u8(format_tag(*format));
                w.u32(*len);
            }
            Self::New { rtl } => {
                w.u8(4);
                w.bool(*rtl);
            }
            Self::Apply(op) => {
                w.u8(5);
                write_op(w, op);
            }
            Self::Paint(view) => {
                w.u8(6);
                write_viewport(w, view);
            }
            Self::Hit(point) => {
                w.u8(7);
                w.i32(point.x);
                w.i32(point.y);
            }
            Self::Describe(window) => {
                w.u8(8);
                w.u32(window.start);
                w.u32(window.len);
            }
            Self::Export(format) => {
                w.u8(9);
                w.u8(format_tag(*format));
            }
            Self::Cancel(request) => {
                w.u8(10);
                w.u32(*request);
            }
            Self::Release(lease) => {
                w.u8(11);
                w.u32(*lease);
            }
            Self::Close => w.u8(12),
            Self::Pdf(pdf) => {
                w.u8(13);
                pdf.write(w);
            }
            Self::Create { format, rtl } => {
                w.u8(14);
                w.u8(format_tag(*format));
                w.bool(*rtl);
            }
            Self::Locate(point) => {
                w.u8(15);
                point.write(w);
            }
            Self::Caret(caret) => {
                w.u8(17);
                caret.write(w);
            }
            Self::Sheet(sheet) => {
                w.u8(16);
                sheet.write(w);
            }
            Self::Scene(scene) => {
                w.u8(40);
                scene.write(w);
            }
            Self::Studio(studio) => {
                w.u8(41);
                studio.write(w);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Hello {
                engine: engine_from(r.u8()?)?,
                release: r.array()?,
                bitmap: r.bool()?,
            },
            2 => Self::Install(PackRef::read(r)?),
            3 => Self::Open {
                format: format_from(r.u8()?)?,
                len: r.u32()?,
            },
            4 => Self::New { rtl: r.bool()? },
            5 => Self::Apply(read_op(r)?),
            6 => Self::Paint(read_viewport(r)?),
            7 => Self::Hit(Point {
                x: r.i32()?,
                y: r.i32()?,
            }),
            8 => Self::Describe(Window {
                start: r.u32()?,
                len: r.u32()?,
            }),
            9 => Self::Export(format_from(r.u8()?)?),
            10 => Self::Cancel(r.u32()?),
            11 => Self::Release(r.u32()?),
            12 => Self::Close,
            13 => Self::Pdf(PdfRequest::read(r)?),
            14 => Self::Create {
                format: format_from(r.u8()?)?,
                rtl: r.bool()?,
            },
            15 => Self::Locate(TextPoint::read(r)?),
            16 => Self::Sheet(SheetRequest::read(r)?),
            17 => Self::Caret(CaretRequest::read(r)?),
            40 => Self::Scene(SceneRequest::read(r)?),
            41 => Self::Studio(StudioAsk::read(r)?),
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

impl WireBody for Reply {
    fn write(&self, w: &mut Writer) {
        match self {
            Self::Ready(caps) => {
                w.u8(1);
                w.u8(engine_tag(caps.engine));
                w.raw(&caps.release);
                w.u8(pixel_tag(caps.pixel));
                w.u8(caps.frame_credits);
                w.u32(caps.max_surface_px);
            }
            Self::Installed(pack) => {
                w.u8(2);
                w.u8(pack.wire());
            }
            Self::Opened(meta) => {
                w.u8(3);
                w.u8(format_tag(meta.format));
                w.u32(meta.blocks);
                w.bool(meta.editable);
                w.bool(meta.rtl);
                for at in meta.across {
                    w.u32(at);
                }
                w.raw(&meta.fingerprint);
            }
            Self::NeedPack(pack) => {
                w.u8(4);
                w.u8(pack.wire());
            }
            Self::Applied { id, next, patch } => {
                w.u8(5);
                w.raw(id);
                w.u32(*next);
                patch.write(w);
            }
            Self::Frame(frame) => {
                w.u8(6);
                write_frame(w, frame);
            }
            Self::Selection(selection) => {
                w.u8(7);
                selection.write(w);
            }
            Self::Semantics(patch) => {
                w.u8(8);
                patch.write(w);
            }
            Self::Bytes { len } => {
                w.u8(9);
                w.u32(*len);
            }
            Self::Failed { code, retryable } => {
                w.u8(10);
                w.u8(code_tag(*code));
                w.bool(*retryable);
            }
            Self::Closed => w.u8(11),
            Self::Pdf(pdf) => {
                w.u8(12);
                pdf.write(w);
            }
            Self::Caret(caret) => {
                w.u8(13);
                caret.write(w);
            }
            Self::View(view) => {
                w.u8(15);
                view.write(w);
            }
            Self::Sheet(sheet) => {
                w.u8(14);
                sheet.write(w);
            }
            Self::Scene(scene) => {
                w.u8(40);
                scene.write(w);
            }
            Self::Studio(studio) => {
                w.u8(41);
                studio.write(w);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => {
                let caps = Caps {
                    engine: engine_from(r.u8()?)?,
                    release: r.array()?,
                    pixel: pixel_from(r.u8()?)?,
                    frame_credits: r.u8()?,
                    max_surface_px: r.u32()?,
                };
                if caps.frame_credits == 0 || caps.max_surface_px == 0 {
                    return Err(WebErrorCode::BadFrame);
                }
                Self::Ready(caps)
            }
            2 => Self::Installed(PackId::from_wire(r.u8()?)?),
            3 => Self::Opened(Meta {
                format: format_from(r.u8()?)?,
                blocks: r.u32()?,
                editable: r.bool()?,
                rtl: r.bool()?,
                across: [r.u32()?, r.u32()?, r.u32()?, r.u32()?],
                fingerprint: r.array()?,
            }),
            4 => Self::NeedPack(PackId::from_wire(r.u8()?)?),
            5 => Self::Applied {
                id: r.array()?,
                next: r.u32()?,
                patch: Patch::read(r)?,
            },
            6 => Self::Frame(read_frame(r)?),
            7 => Self::Selection(Selection::read(r)?),
            8 => Self::Semantics(Patch::read(r)?),
            9 => Self::Bytes { len: r.u32()? },
            10 => Self::Failed {
                code: code_from(r.u8()?)?,
                retryable: r.bool()?,
            },
            11 => Self::Closed,
            12 => Self::Pdf(PdfReply::read(r)?),
            13 => Self::Caret(Caret::read(r)?),
            15 => Self::View(CaretView::read(r)?),
            14 => Self::Sheet(SheetReply::read(r)?),
            40 => Self::Scene(SceneReply::read(r)?),
            41 => Self::Studio(StudioView::read(r)?),
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}
