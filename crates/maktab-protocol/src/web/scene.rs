//! Bounded wire types for Rosoom diagrams, Shara2e7 slide decks, presenter mode,
//! and the isolated audience channel (`S01-06`).
//!
//! Every collection length, coordinate, rotation, string length, and enum discriminant
//! is strictly validated on decode so untrusted headers cannot allocate or pass non-finite
//! geometry into the worker or shell.
//!
//! [`AudienceEvent`] intentionally carries no speaker notes, source bytes, URLs, error
//! strings, or edit capabilities so private presenter state cannot cross the audience
//! boundary by construction.

use super::frame::{
    read_frame, read_viewport, write_frame, write_viewport, FrameMeta, PixelMode, Reader, Viewport,
    Writer,
};
use super::line::{LineAct, LineAsk, LineEnd, LineMove, LinePart, LineRoute, LineView};
use super::look::{read_option, write_option, DiagramLook, Look, LookChange, LookRun};
use super::pack::FaceFamily;
use super::{LocalFormat, WebErrorCode};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum pages carried in one diagram summary (matches Rosoom's 64-page cap).
pub const MAX_DIAGRAM_PAGES: usize = 64;
/// Maximum nodes carried in one diagram page summary.
pub const MAX_SUMMARY_NODES: usize = 512;
/// The most objects of a diagram that get a new look in one step: all of a page.
pub const MAX_FORMAT_TARGETS: usize = MAX_SUMMARY_NODES + MAX_SUMMARY_EDGES;
/// Maximum edges carried in one diagram page summary.
pub const MAX_SUMMARY_EDGES: usize = 512;
/// Maximum waypoints/points carried per resolved connector summary.
pub const MAX_EDGE_POINTS: usize = 64;
/// Maximum slides carried in one deck summary (matches Shara2e7's 512-slide cap).
pub const MAX_DECK_SLIDES: usize = 512;
/// Maximum shapes carried per slide in one deck summary.
pub const MAX_SUMMARY_SHAPES: usize = 128;
/// Maximum UTF-8 bytes in one node/edge label (matches Rosoom's 4,096-byte cap).
pub const MAX_SCENE_LABEL_BYTES: usize = 4_096;
/// Maximum UTF-8 bytes in one slide shape text payload (matches shara2e7-core 64 KiB cap).
pub const MAX_SLIDE_TEXT_BYTES: usize = 65_536;
/// Maximum UTF-8 bytes in one slide's speaker notes (matches shara2e7-core 64 KiB cap).
pub const MAX_SLIDE_NOTES_BYTES: usize = 65_536;
/// Maximum UTF-8 bytes in the list of what a save leaves out.
pub const MAX_LOSSES_BYTES: usize = 16_384;
/// Maximum UTF-8 bytes in a diagram page name or slide title summary.
pub const MAX_SCENE_NAME_BYTES: usize = 256;
/// Maximum canvas coordinate extent accepted across the wire.
pub const MAX_SCENE_COORD: f32 = 100_000.0;
/// Maximum slide render long edge in device pixels (within the 4 MP frame ceiling).
pub const MAX_SLIDE_LONG_EDGE: u32 = 2048;

/// Built-in Rosoom diagram node geometry kind.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DiagramNodeKind {
    Rectangle,
    RoundedRect,
    Ellipse,
    Diamond,
    Cylinder,
    Parallelogram,
    TextBox,
}

impl DiagramNodeKind {
    pub const fn wire(self) -> u8 {
        match self {
            Self::Rectangle => 1,
            Self::RoundedRect => 2,
            Self::Ellipse => 3,
            Self::Diamond => 4,
            Self::Cylinder => 5,
            Self::Parallelogram => 6,
            Self::TextBox => 7,
        }
    }

    pub fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        match tag {
            1 => Ok(Self::Rectangle),
            2 => Ok(Self::RoundedRect),
            3 => Ok(Self::Ellipse),
            4 => Ok(Self::Diamond),
            5 => Ok(Self::Cylinder),
            6 => Ok(Self::Parallelogram),
            7 => Ok(Self::TextBox),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Anchor port on a diagram node.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ScenePort {
    North,
    South,
    East,
    West,
    Center,
    /// Wherever the line meets the node.
    Floating,
    /// What is found at this place, for a connector that is let go there: the point of the
    /// shape within `reach`, else the shape itself. `reach` counts in parts of a unit, see
    /// [`NEAR_PARTS`](super::line::NEAR_PARTS). The node is the one the page has there.
    Near {
        at: ScenePoint,
        reach: u32,
    },
}

impl ScenePort {
    /// The ports with a place of their own.
    pub const ALL: [Self; 5] = [
        Self::North,
        Self::South,
        Self::East,
        Self::West,
        Self::Center,
    ];

    pub const fn wire(self) -> u8 {
        match self {
            Self::North => 1,
            Self::South => 2,
            Self::East => 3,
            Self::West => 4,
            Self::Center => 5,
            Self::Floating => 6,
            Self::Near { .. } => 7,
        }
    }

    fn write(self, w: &mut Writer) {
        w.u8(self.wire());
        if let Self::Near { at, reach } = self {
            at.write(w);
            w.u32(reach);
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            1 => Ok(Self::North),
            2 => Ok(Self::South),
            3 => Ok(Self::East),
            4 => Ok(Self::West),
            5 => Ok(Self::Center),
            6 => Ok(Self::Floating),
            7 => Ok(Self::Near {
                at: ScenePoint::read(r)?,
                reach: r.u32()?,
            }),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Starter slide layout templates for Shara2e7.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SlideLayout {
    Blank,
    Title,
    TitleAndContent,
    SectionHeader,
    TwoContent,
}

impl SlideLayout {
    pub const fn wire(self) -> u8 {
        match self {
            Self::Blank => 1,
            Self::Title => 2,
            Self::TitleAndContent => 3,
            Self::SectionHeader => 4,
            Self::TwoContent => 5,
        }
    }

    pub fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        match tag {
            1 => Ok(Self::Blank),
            2 => Ok(Self::Title),
            3 => Ok(Self::TitleAndContent),
            4 => Ok(Self::SectionHeader),
            5 => Ok(Self::TwoContent),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Primitive slide shape kinds for Shara2e7.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SlideShapeKind {
    TextBox,
    Rect,
    RoundRect,
    Ellipse,
    Diamond,
    Line,
    Arrow,
}

impl SlideShapeKind {
    pub const fn wire(self) -> u8 {
        match self {
            Self::TextBox => 1,
            Self::Rect => 2,
            Self::RoundRect => 3,
            Self::Ellipse => 4,
            Self::Diamond => 5,
            Self::Line => 6,
            Self::Arrow => 7,
        }
    }

    pub fn from_wire(tag: u8) -> Result<Self, WebErrorCode> {
        match tag {
            1 => Ok(Self::TextBox),
            2 => Ok(Self::Rect),
            3 => Ok(Self::RoundRect),
            4 => Ok(Self::Ellipse),
            5 => Ok(Self::Diamond),
            6 => Ok(Self::Line),
            7 => Ok(Self::Arrow),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Finite 2D point in document CSS pixels, stored as canonical IEEE-754 bits for `Eq`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ScenePoint {
    x_bits: u32,
    y_bits: u32,
}

impl ScenePoint {
    pub fn new(x: f32, y: f32) -> Result<Self, WebErrorCode> {
        if !x.is_finite()
            || !y.is_finite()
            || x.abs() > MAX_SCENE_COORD
            || y.abs() > MAX_SCENE_COORD
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            x_bits: canonical_f32_bits(x),
            y_bits: canonical_f32_bits(y),
        })
    }

    pub fn x(self) -> f32 {
        f32::from_bits(self.x_bits)
    }

    pub fn y(self) -> f32 {
        f32::from_bits(self.y_bits)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.x_bits);
        w.u32(self.y_bits);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let x_bits = read_canonical_coord_bits(r)?;
        let y_bits = read_canonical_coord_bits(r)?;
        Ok(Self { x_bits, y_bits })
    }
}

/// Finite 2D translation delta in document CSS pixels.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SceneDelta {
    dx_bits: u32,
    dy_bits: u32,
}

impl SceneDelta {
    pub fn new(dx: f32, dy: f32) -> Result<Self, WebErrorCode> {
        if !dx.is_finite()
            || !dy.is_finite()
            || dx.abs() > MAX_SCENE_COORD
            || dy.abs() > MAX_SCENE_COORD
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            dx_bits: canonical_f32_bits(dx),
            dy_bits: canonical_f32_bits(dy),
        })
    }

    pub fn dx(self) -> f32 {
        f32::from_bits(self.dx_bits)
    }

    pub fn dy(self) -> f32 {
        f32::from_bits(self.dy_bits)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.dx_bits);
        w.u32(self.dy_bits);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let dx_bits = read_canonical_coord_bits(r)?;
        let dy_bits = read_canonical_coord_bits(r)?;
        Ok(Self { dx_bits, dy_bits })
    }
}

/// Finite positive bounding box in document CSS pixels.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SceneRect {
    x_bits: u32,
    y_bits: u32,
    w_bits: u32,
    h_bits: u32,
}

impl SceneRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Result<Self, WebErrorCode> {
        if ![x, y, w, h].iter().all(|v| v.is_finite())
            || w <= 0.0
            || h <= 0.0
            || x.abs() > MAX_SCENE_COORD
            || y.abs() > MAX_SCENE_COORD
            || w > MAX_SCENE_COORD
            || h > MAX_SCENE_COORD
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            x_bits: canonical_f32_bits(x),
            y_bits: canonical_f32_bits(y),
            w_bits: canonical_f32_bits(w),
            h_bits: canonical_f32_bits(h),
        })
    }

    pub fn x(self) -> f32 {
        f32::from_bits(self.x_bits)
    }

    pub fn y(self) -> f32 {
        f32::from_bits(self.y_bits)
    }

    pub fn w(self) -> f32 {
        f32::from_bits(self.w_bits)
    }

    pub fn h(self) -> f32 {
        f32::from_bits(self.h_bits)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.x_bits);
        w.u32(self.y_bits);
        w.u32(self.w_bits);
        w.u32(self.h_bits);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let x_bits = read_canonical_coord_bits(r)?;
        let y_bits = read_canonical_coord_bits(r)?;
        let w_bits = read_positive_dim_bits(r)?;
        let h_bits = read_positive_dim_bits(r)?;
        Ok(Self {
            x_bits,
            y_bits,
            w_bits,
            h_bits,
        })
    }
}

pub(super) fn canonical_f32_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

/// Finite angle in degrees (normalized to `[0, 360)` on construction).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SceneAngle(u32);

impl SceneAngle {
    pub fn new(degrees: f32) -> Result<Self, WebErrorCode> {
        if !degrees.is_finite() {
            return Err(WebErrorCode::BadFrame);
        }
        let mut norm = degrees.rem_euclid(360.0);
        if norm >= 360.0 || norm == 0.0 {
            norm = 0.0;
        }
        Ok(Self(norm.to_bits()))
    }

    pub fn degrees(self) -> f32 {
        f32::from_bits(self.0)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.0);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let bits = r.u32()?;
        let degrees = f32::from_bits(bits);
        if !degrees.is_finite()
            || !(0.0..360.0).contains(&degrees)
            || bits != canonical_f32_bits(degrees)
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self(bits))
    }
}

/// Stable logical target inside a Rosoom diagram page or Shara2e7 slide.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SceneTarget {
    Node { page: u32, node: u64 },
    Edge { page: u32, edge: u64 },
    Shape { slide: u64, shape: u64 },
}

impl SceneTarget {
    pub const fn semantic_id(self) -> u64 {
        match self {
            Self::Node { node, .. } => node,
            Self::Edge { edge, .. } => edge,
            Self::Shape { shape, .. } => shape,
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match *self {
            Self::Node { page, node } => {
                w.u8(1);
                w.u32(page);
                w.u64(node);
            }
            Self::Edge { page, edge } => {
                w.u8(2);
                w.u32(page);
                w.u64(edge);
            }
            Self::Shape { slide, shape } => {
                w.u8(3);
                w.u64(slide);
                w.u64(shape);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            1 => Ok(Self::Node {
                page: r.u32()?,
                node: r.u64()?,
            }),
            2 => Ok(Self::Edge {
                page: r.u32()?,
                edge: r.u64()?,
            }),
            3 => Ok(Self::Shape {
                slide: r.u64()?,
                shape: r.u64()?,
            }),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Reference to a port on a Rosoom diagram node.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PortRef {
    pub page: u32,
    pub node: u64,
    pub port: ScenePort,
}

impl PortRef {
    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.page);
        w.u64(self.node);
        self.port.write(w);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            page: r.u32()?,
            node: r.u64()?,
            port: ScenePort::read(r)?,
        })
    }
}

/// A text that is typed live.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextPlace {
    /// The text of a shape, a diagram node or a connector.
    On(SceneTarget),
    /// The speaker notes of a slide.
    Notes(u64),
}

impl TextPlace {
    /// The longest text that fits here.
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::On(SceneTarget::Shape { .. }) => MAX_SLIDE_TEXT_BYTES,
            Self::On(_) => MAX_SCENE_LABEL_BYTES,
            Self::Notes(_) => MAX_SLIDE_NOTES_BYTES,
        }
    }
}

/// One change made while typing. It carries only what changed, so a long text typed
/// letter by letter does not fill the journal with copies of itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TypedText {
    pub place: TextPlace,
    /// [`text_sum`] of the text this change was made to.
    pub base: u32,
    /// Bytes `start..end` of that text are replaced by `text`.
    pub start: u32,
    pub end: u32,
    pub text: String,
    /// A new direction, when the text was written anew. `None` keeps the old one.
    pub rtl: Option<bool>,
    pub join: TypeJoin,
    /// How many edits this one stands for: one, or more in a log that joined them.
    pub steps: u32,
}

/// How a typed change belongs to the one before it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TypeJoin {
    /// A new undo step.
    New,
    /// The same undo step, at another place in the text.
    Step,
    /// The same undo step, where the last change was made. What a run of such changes
    /// does depends only on the text before it and the text after it, so that the run
    /// can be kept as one change. See [`TypedText::then`].
    Run,
}

impl TypeJoin {
    const ALL: [Self; 3] = [Self::New, Self::Step, Self::Run];
}

impl TypedText {
    /// This change and `next`, which goes on where it was made, as one change.
    pub fn then(&self, next: &Self) -> Option<Self> {
        if self.place != next.place || next.join != TypeJoin::Run {
            return None;
        }
        let len = u32::try_from(self.text.len()).ok()?;
        let typed_to = self.start.checked_add(len)?;
        if next.start > next.end || next.start > typed_to || next.end < self.start {
            return None;
        }
        let before = self
            .text
            .get(..next.start.saturating_sub(self.start) as usize)?;
        let after = self
            .text
            .get((next.end.min(typed_to) - self.start) as usize..)?;
        Some(Self {
            place: self.place,
            base: self.base,
            start: self.start.min(next.start),
            end: self.end.checked_add(next.end.saturating_sub(typed_to))?,
            text: [before, next.text.as_str(), after].concat(),
            rtl: next.rtl.or(self.rtl),
            join: self.join,
            steps: self.steps.checked_add(next.steps)?,
        })
    }

    /// The text after this change. A change made to any other text than `now` is
    /// refused, so it can never land in the wrong place.
    pub fn apply(&self, now: &str) -> Result<String, WebErrorCode> {
        let (start, end) = (self.start as usize, self.end as usize);
        if text_sum(now) != self.base
            || start > end
            || !now.is_char_boundary(start)
            || !now.is_char_boundary(end)
        {
            return Err(WebErrorCode::Conflict);
        }
        let next = [&now[..start], self.text.as_str(), &now[end..]].concat();
        if next.len() > self.place.max_bytes() {
            return Err(WebErrorCode::Limit);
        }
        Ok(next)
    }
}

/// Short checksum (FNV-1a) that tells two versions of a text apart.
pub fn text_sum(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |sum, byte| {
        (sum ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// Horizontal alignment of a text as it is drawn.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextSide {
    Left,
    Center,
    Right,
    Justify,
}

impl TextSide {
    pub(crate) const ALL: [Self; 4] = [Self::Left, Self::Center, Self::Right, Self::Justify];
}

/// Where a text stands between the top and the bottom of its box.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextStand {
    Top,
    Middle,
    Bottom,
}

impl TextStand {
    const ALL: [Self; 3] = [Self::Top, Self::Middle, Self::Bottom];
}

/// How the engine draws the text of a target, so that a caret can stand in its place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextStyle {
    pub target: SceneTarget,
    /// The box the text is laid out in, before its turn. Text that goes up or down has
    /// a box as wide as its lines are long, and the turn of its lines is in `angle` too.
    pub bounds: SceneRect,
    pub angle: SceneAngle,
    /// Space kept free at the sides, and at the top and bottom.
    pub inset: ScenePoint,
    size_bits: u32,
    pub color: [u8; 4],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub side: TextSide,
    pub stand: TextStand,
    pub rtl: bool,
}

impl TextStyle {
    /// A plain style of `size` page units, centred in `bounds`.
    pub fn new(
        target: SceneTarget,
        bounds: SceneRect,
        angle: SceneAngle,
        size: f32,
    ) -> Result<Self, WebErrorCode> {
        if !size.is_finite() || size <= 0.0 || size > MAX_SCENE_COORD {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            target,
            bounds,
            angle,
            inset: ScenePoint::new(0.0, 0.0)?,
            size_bits: size.to_bits(),
            color: [0, 0, 0, 255],
            bold: false,
            italic: false,
            underline: false,
            side: TextSide::Center,
            stand: TextStand::Middle,
            rtl: false,
        })
    }

    pub fn size(&self) -> f32 {
        f32::from_bits(self.size_bits)
    }

    fn write(&self, w: &mut Writer) {
        self.target.write(w);
        self.bounds.write(w);
        self.angle.write(w);
        self.inset.write(w);
        w.u32(self.size_bits);
        w.u32(u32::from_le_bytes(self.color));
        w.bool(self.bold);
        w.bool(self.italic);
        w.bool(self.underline);
        w.u8(self.side as u8);
        w.u8(self.stand as u8);
        w.bool(self.rtl);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            target: SceneTarget::read(r)?,
            bounds: SceneRect::read(r)?,
            angle: SceneAngle::read(r)?,
            inset: ScenePoint::read(r)?,
            size_bits: read_positive_dim_bits(r)?,
            color: r.u32()?.to_le_bytes(),
            bold: r.bool()?,
            italic: r.bool()?,
            underline: r.bool()?,
            side: *TextSide::ALL
                .get(usize::from(r.u8()?))
                .ok_or(WebErrorCode::BadFrame)?,
            stand: *TextStand::ALL
                .get(usize::from(r.u8()?))
                .ok_or(WebErrorCode::BadFrame)?,
            rtl: r.bool()?,
        })
    }
}

/// An arrow key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

impl Arrow {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];
}

/// An arrow key goes down, or repeats because it is held down.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct KeyPress {
    pub arrow: Arrow,
    /// The key was not let go since its last move, and nothing else was done.
    pub repeats: bool,
    /// When, in milliseconds on the clock of the page.
    pub at: u64,
}

/// Revision-bound scene mutations for Rosoom diagrams and Shara2e7 decks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SceneOp {
    Move {
        target: SceneTarget,
        delta: SceneDelta,
    },
    Resize {
        target: SceneTarget,
        bounds: SceneRect,
    },
    Rotate {
        target: SceneTarget,
        angle: SceneAngle,
    },
    Label {
        target: SceneTarget,
        text: String,
        rtl: Option<bool>,
    },
    AddNode {
        page: u32,
        kind: DiagramNodeKind,
        bounds: SceneRect,
        label: String,
        rtl: Option<bool>,
    },
    DeleteTarget {
        target: SceneTarget,
    },
    Connect {
        from: PortRef,
        to: PortRef,
        route: LineRoute,
        label: String,
    },
    BringToFront {
        target: SceneTarget,
    },
    SendToBack {
        target: SceneTarget,
    },
    AddSlide {
        after_slide: Option<u64>,
        layout: SlideLayout,
        rtl: bool,
    },
    DuplicateSlide {
        slide: u64,
    },
    DeleteSlide {
        slide: u64,
    },
    MoveSlide {
        slide: u64,
        to_index: u32,
    },
    SetSlideHidden {
        slide: u64,
        hidden: bool,
    },
    AddSlideShape {
        slide: u64,
        kind: SlideShapeKind,
        bounds: SceneRect,
        text: String,
        rtl: bool,
    },
    Notes {
        slide: u64,
        text: String,
    },
    BeginDeckEdit,
    Undo,
    Redo,
    /// Text typed in place, sent while the caret is still in it.
    Type(TypedText),
    /// Give all of `target` one new look.
    Format {
        target: SceneTarget,
        change: LookChange,
    },
    /// Give all of several objects of a diagram one new look, in one undo step.
    FormatAll {
        targets: Vec<SceneTarget>,
        change: LookChange,
    },
    /// Drag one part of a connector to a place.
    Bend {
        target: SceneTarget,
        part: LinePart,
        to: ScenePoint,
        /// How far the corners beside it pull it into line, in parts of a page unit: see
        /// [`super::line::NEAR_PARTS`].
        near: u32,
        /// Keep the line before it level or upright.
        level: bool,
    },
    /// Take a bend out of a connector, or a part of a right-angled one.
    RemoveBend {
        target: SceneTarget,
        part: LinePart,
    },
    /// Attach the start or the end of a connector to something else, or to nothing.
    SetEnd {
        target: SceneTarget,
        start: bool,
        to: LineEnd,
    },
    /// What a pointer or a key does to a connector: one of those above, or a move.
    Line(LineMove),
    /// What an arrow key moves in a diagram. All of it is one undo step while the key is held.
    Press {
        key: KeyPress,
        /// A [`SceneOp::Move`], or a [`SceneOp::Line`] that moves something.
        moves: Box<SceneOp>,
    },
}

impl SceneOp {
    /// What is done to the document, whatever key does it.
    pub fn deed(&self) -> &Self {
        match self {
            Self::Press { moves, .. } => moves,
            _ => self,
        }
    }

    /// How many revisions this edit moves the document on.
    pub const fn steps(&self) -> u32 {
        match self {
            Self::Type(edit) => edit.steps,
            _ => 1,
        }
    }

    /// Heap allocation held by this operation for journal budget accounting.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Label { text, .. }
            | Self::AddSlideShape { text, .. }
            | Self::Notes { text, .. }
            | Self::Type(TypedText { text, .. }) => text.capacity(),
            Self::AddNode { label, .. } | Self::Connect { label, .. } => label.capacity(),
            Self::Format { change, .. } => change.heap_bytes(),
            Self::FormatAll { targets, change } => {
                targets.capacity() * core::mem::size_of::<SceneTarget>() + change.heap_bytes()
            }
            Self::Press { .. } => core::mem::size_of::<Self>(),
            _ => 0,
        }
    }

    /// True when every text fits the caps the worker decodes with, so a text that is
    /// too long is refused before it is sent instead of failing as a broken message.
    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::Label { target, text, .. } => {
                text.len()
                    <= match target {
                        SceneTarget::Shape { .. } => MAX_SLIDE_TEXT_BYTES,
                        _ => MAX_SCENE_LABEL_BYTES,
                    }
            }
            Self::AddNode { label, .. } | Self::Connect { label, .. } => {
                label.len() <= MAX_SCENE_LABEL_BYTES
            }
            Self::AddSlideShape { text, .. } => text.len() <= MAX_SLIDE_TEXT_BYTES,
            Self::Notes { text, .. } => text.len() <= MAX_SLIDE_NOTES_BYTES,
            Self::Type(edit) => edit.text.len() <= edit.place.max_bytes(),
            Self::Format { change, .. } => change.is_valid(),
            Self::FormatAll { targets, change } => {
                (1..=MAX_FORMAT_TARGETS).contains(&targets.len()) && change.is_valid()
            }
            _ => true,
        }
    }

    pub const fn action_name(&self) -> &'static str {
        match self {
            Self::Move { .. } | Self::Press { .. } => "move",
            Self::Resize { .. } => "resize",
            Self::Rotate { .. } => "rotate",
            Self::Label { .. } => "label",
            Self::AddNode { .. } => "add_node",
            Self::DeleteTarget { .. } => "delete",
            Self::Connect { .. } => "connect",
            Self::BringToFront { .. } | Self::SendToBack { .. } => "reorder",
            Self::AddSlide { .. } => "add_slide",
            Self::DuplicateSlide { .. } => "duplicate_slide",
            Self::DeleteSlide { .. } => "delete_slide",
            Self::MoveSlide { .. } => "move_slide",
            Self::SetSlideHidden { .. } => "hide_slide",
            Self::AddSlideShape { .. } => "add_shape",
            Self::Notes { .. } => "notes",
            Self::BeginDeckEdit => "begin_edit",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Type(edit) => match edit.place {
                TextPlace::On(_) => "label",
                TextPlace::Notes(_) => "notes",
            },
            Self::Format { .. } | Self::FormatAll { .. } => "format",
            Self::Bend { .. } | Self::RemoveBend { .. } | Self::Line(_) => "bend",
            Self::SetEnd { .. } => "reconnect",
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Move { target, delta } => {
                w.u8(1);
                target.write(w);
                delta.write(w);
            }
            Self::Resize { target, bounds } => {
                w.u8(2);
                target.write(w);
                bounds.write(w);
            }
            Self::Rotate { target, angle } => {
                w.u8(3);
                target.write(w);
                angle.write(w);
            }
            Self::Label { target, text, rtl } => {
                w.u8(4);
                target.write(w);
                w.str(text);
                write_opt_bool(w, *rtl);
            }
            Self::AddNode {
                page,
                kind,
                bounds,
                label,
                rtl,
            } => {
                w.u8(5);
                w.u32(*page);
                w.u8(kind.wire());
                bounds.write(w);
                w.str(label);
                write_opt_bool(w, *rtl);
            }
            Self::DeleteTarget { target } => {
                w.u8(6);
                target.write(w);
            }
            Self::Connect {
                from,
                to,
                route,
                label,
            } => {
                w.u8(7);
                from.write(w);
                to.write(w);
                w.u8(*route as u8);
                w.str(label);
            }
            Self::BringToFront { target } => {
                w.u8(8);
                target.write(w);
            }
            Self::SendToBack { target } => {
                w.u8(9);
                target.write(w);
            }
            Self::AddSlide {
                after_slide,
                layout,
                rtl,
            } => {
                w.u8(10);
                write_opt_u64(w, *after_slide);
                w.u8(layout.wire());
                w.bool(*rtl);
            }
            Self::DuplicateSlide { slide } => {
                w.u8(11);
                w.u64(*slide);
            }
            Self::DeleteSlide { slide } => {
                w.u8(12);
                w.u64(*slide);
            }
            Self::MoveSlide { slide, to_index } => {
                w.u8(13);
                w.u64(*slide);
                w.u32(*to_index);
            }
            Self::SetSlideHidden { slide, hidden } => {
                w.u8(14);
                w.u64(*slide);
                w.bool(*hidden);
            }
            Self::AddSlideShape {
                slide,
                kind,
                bounds,
                text,
                rtl,
            } => {
                w.u8(15);
                w.u64(*slide);
                w.u8(kind.wire());
                bounds.write(w);
                w.str(text);
                w.bool(*rtl);
            }
            Self::Notes { slide, text } => {
                w.u8(16);
                w.u64(*slide);
                w.str(text);
            }
            Self::BeginDeckEdit => w.u8(17),
            Self::Undo => w.u8(18),
            Self::Redo => w.u8(19),
            Self::Type(edit) => {
                w.u8(20);
                match edit.place {
                    TextPlace::On(target) => {
                        w.u8(1);
                        target.write(w);
                    }
                    TextPlace::Notes(slide) => {
                        w.u8(2);
                        w.u64(slide);
                    }
                }
                w.u32(edit.base);
                w.u32(edit.start);
                w.u32(edit.end);
                w.str(&edit.text);
                write_opt_bool(w, edit.rtl);
                w.u8(edit.join as u8);
                w.u32(edit.steps);
            }
            Self::Format { target, change } => {
                w.u8(21);
                target.write(w);
                change.write(w);
            }
            Self::FormatAll { targets, change } => {
                w.u8(22);
                w.u32(targets.len() as u32);
                for target in targets {
                    target.write(w);
                }
                change.write(w);
            }
            Self::Bend {
                target,
                part,
                to,
                near,
                level,
            } => {
                w.u8(23);
                target.write(w);
                part.write(w);
                to.write(w);
                w.u32(*near);
                w.bool(*level);
            }
            Self::RemoveBend { target, part } => {
                w.u8(24);
                target.write(w);
                part.write(w);
            }
            Self::SetEnd { target, start, to } => {
                w.u8(25);
                target.write(w);
                w.bool(*start);
                to.write(w);
            }
            Self::Line(line) => {
                w.u8(26);
                line.write(w);
            }
            Self::Press { key, moves } => {
                w.u8(27);
                w.u8(key.arrow as u8);
                w.bool(key.repeats);
                w.u64(key.at);
                moves.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Move {
                target: SceneTarget::read(r)?,
                delta: SceneDelta::read(r)?,
            },
            2 => Self::Resize {
                target: SceneTarget::read(r)?,
                bounds: SceneRect::read(r)?,
            },
            3 => Self::Rotate {
                target: SceneTarget::read(r)?,
                angle: SceneAngle::read(r)?,
            },
            4 => Self::Label {
                target: SceneTarget::read(r)?,
                text: r.string(MAX_SLIDE_TEXT_BYTES)?,
                rtl: read_opt_bool(r)?,
            },
            5 => Self::AddNode {
                page: r.u32()?,
                kind: DiagramNodeKind::from_wire(r.u8()?)?,
                bounds: SceneRect::read(r)?,
                label: r.string(MAX_SCENE_LABEL_BYTES)?,
                rtl: read_opt_bool(r)?,
            },
            6 => Self::DeleteTarget {
                target: SceneTarget::read(r)?,
            },
            7 => Self::Connect {
                from: PortRef::read(r)?,
                to: PortRef::read(r)?,
                route: LineRoute::read(r)?,
                label: r.string(MAX_SCENE_LABEL_BYTES)?,
            },
            8 => Self::BringToFront {
                target: SceneTarget::read(r)?,
            },
            9 => Self::SendToBack {
                target: SceneTarget::read(r)?,
            },
            10 => Self::AddSlide {
                after_slide: read_opt_u64(r)?,
                layout: SlideLayout::from_wire(r.u8()?)?,
                rtl: r.bool()?,
            },
            11 => Self::DuplicateSlide { slide: r.u64()? },
            12 => Self::DeleteSlide { slide: r.u64()? },
            13 => Self::MoveSlide {
                slide: r.u64()?,
                to_index: r.u32()?,
            },
            14 => Self::SetSlideHidden {
                slide: r.u64()?,
                hidden: r.bool()?,
            },
            15 => Self::AddSlideShape {
                slide: r.u64()?,
                kind: SlideShapeKind::from_wire(r.u8()?)?,
                bounds: SceneRect::read(r)?,
                text: r.string(MAX_SLIDE_TEXT_BYTES)?,
                rtl: r.bool()?,
            },
            16 => Self::Notes {
                slide: r.u64()?,
                text: r.string(MAX_SLIDE_NOTES_BYTES)?,
            },
            17 => Self::BeginDeckEdit,
            18 => Self::Undo,
            19 => Self::Redo,
            20 => {
                let place = match r.u8()? {
                    1 => TextPlace::On(SceneTarget::read(r)?),
                    2 => TextPlace::Notes(r.u64()?),
                    _ => return Err(WebErrorCode::BadFrame),
                };
                Self::Type(TypedText {
                    place,
                    base: r.u32()?,
                    start: r.u32()?,
                    end: r.u32()?,
                    text: r.string(place.max_bytes())?,
                    rtl: read_opt_bool(r)?,
                    join: *TypeJoin::ALL
                        .get(usize::from(r.u8()?))
                        .ok_or(WebErrorCode::BadFrame)?,
                    steps: match r.u32()? {
                        0 => return Err(WebErrorCode::BadFrame),
                        steps => steps,
                    },
                })
            }
            21 => Self::Format {
                target: SceneTarget::read(r)?,
                change: LookChange::read(r)?,
            },
            22 => {
                let count = r.u32()? as usize;
                if !(1..=MAX_FORMAT_TARGETS).contains(&count) {
                    return Err(WebErrorCode::BadFrame);
                }
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(SceneTarget::read(r)?);
                }
                Self::FormatAll {
                    targets,
                    change: LookChange::read(r)?,
                }
            }
            23 => Self::Bend {
                target: SceneTarget::read(r)?,
                part: LinePart::read(r)?,
                to: ScenePoint::read(r)?,
                near: r.u32()?,
                level: r.bool()?,
            },
            24 => Self::RemoveBend {
                target: SceneTarget::read(r)?,
                part: LinePart::read(r)?,
            },
            25 => Self::SetEnd {
                target: SceneTarget::read(r)?,
                start: r.bool()?,
                to: LineEnd::read(r)?,
            },
            26 => Self::Line(LineMove::read(r)?),
            27 => Self::Press {
                key: KeyPress {
                    arrow: *Arrow::ALL
                        .get(usize::from(r.u8()?))
                        .ok_or(WebErrorCode::BadFrame)?,
                    repeats: r.bool()?,
                    at: r.u64()?,
                },
                // Nothing else, and so no key within a key either.
                moves: Box::new(match r.u8()? {
                    1 => Self::Move {
                        target: SceneTarget::read(r)?,
                        delta: SceneDelta::read(r)?,
                    },
                    26 => Some(LineMove::read(r)?)
                        .filter(|line| matches!(line.act, LineAct::Move(_)))
                        .map(Self::Line)
                        .ok_or(WebErrorCode::BadFrame)?,
                    _ => return Err(WebErrorCode::BadFrame),
                }),
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// What a drag will do when the pointer lets go now. A page can be drawn with it, and
/// the document stays as it is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SceneTrial {
    /// A move, a resize, a turn, a new connector, or a change to one.
    Edit(SceneOp),
    /// A new connector that has no second shape yet. It ends at the pointer.
    Line { from: PortRef, to: ScenePoint },
}

impl SceneTrial {
    /// The only edits that are made by dragging.
    const fn is_dragged(op: &SceneOp) -> bool {
        matches!(
            op,
            SceneOp::Move { .. }
                | SceneOp::Resize { .. }
                | SceneOp::Rotate { .. }
                | SceneOp::Connect { .. }
                | SceneOp::Bend { .. }
                | SceneOp::SetEnd { .. }
                | SceneOp::Line(LineMove {
                    act: LineAct::Drag { .. },
                    ..
                })
        )
    }

    fn write(&self, w: &mut Writer) {
        match self {
            Self::Edit(op) => {
                w.u8(1);
                op.write(w);
            }
            Self::Line { from, to } => {
                w.u8(2);
                from.write(w);
                to.write(w);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            1 => Some(SceneOp::read(r)?)
                .filter(Self::is_dragged)
                .map(Self::Edit)
                .ok_or(WebErrorCode::BadFrame),
            2 => Ok(Self::Line {
                from: PortRef::read(r)?,
                to: ScenePoint::read(r)?,
            }),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// Scene-specific read/render requests carried in `Request::Scene`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SceneRequest {
    Inspect,
    HitTest {
        page_or_slide: u64,
        point: ScenePoint,
    },
    RenderSlide {
        slide: u64,
        long_edge: u32,
        thumbnail: bool,
    },
    RenderPage {
        page: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        scale: u32,
        font_epoch: u32,
        /// Draw the page as it will be after this drag. It is refused when the document
        /// has another revision than the request, so no drag is ever shown twice.
        trial: Option<Box<SceneTrial>>,
    },
    /// One of the pictures that show a diagram page side by side. Lines and letters go on
    /// from one into the next.
    RenderTile {
        page: u32,
        view: Viewport,
        /// The number of the picture that they make.
        picture: u32,
    },
    /// What is no longer the same in the picture they made. Answered with
    /// [`SceneReply::Redrawn`].
    Redraw(Box<Redraw>),
    /// Fetch full untruncated notes and shape text for a single slide (up to 64 KiB each).
    SlideDetail {
        slide: u64,
    },
    /// The caret is in the text of this target, or in none. The page is then drawn
    /// without that text, which the shell shows itself, and the answer says how.
    EditText(Option<SceneTarget>),
    /// The regular font of this family, as the engine draws with it. The shell shows
    /// text being typed in the same letters. Answered with the bytes of the font file.
    Face(FaceFamily),
    /// The same, in bold.
    BoldFace(FaceFamily),
    /// What the opened file has that a save as it is now leaves out, in Arabic with `rtl`.
    Losses {
        rtl: bool,
    },
    /// What can be taken hold of on this connector.
    Line(LineAsk),
}

/// The most areas of one [`Redrawn`].
pub const MAX_REDRAWN_AREAS: usize = 64;

/// Asks for what is not the same any more in a picture of a diagram page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Redraw {
    pub page: u32,
    /// The whole picture. It has more pixels than one frame may have.
    pub view: Viewport,
    /// The picture that is on screen.
    pub base: u32,
    /// The number it gets with this change.
    pub picture: u32,
    /// As for [`SceneRequest::RenderPage`].
    pub trial: Option<Box<SceneTrial>>,
}

/// The changed areas of a picture, side by side in one frame, so that they are shown together.
/// Without a frame nothing has changed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Redrawn {
    pub frame: Option<FrameMeta>,
    pub areas: Vec<RedrawnArea>,
}

/// An area of a picture, and where in the frame its pixels are.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RedrawnArea {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub from: (u32, u32),
}

impl RedrawnArea {
    /// It lies in a picture of this size, and its pixels in a frame of that one.
    pub fn fits(&self, picture: (u32, u32), frame: (u32, u32)) -> bool {
        let inside = |at: u32, len: u32, of: u32| at.checked_add(len).is_some_and(|end| end <= of);
        self.w > 0
            && self.h > 0
            && inside(self.x, self.w, picture.0)
            && inside(self.y, self.h, picture.1)
            && inside(self.from.0, self.w, frame.0)
            && inside(self.from.1, self.h, frame.1)
    }
}

impl Redrawn {
    fn write(&self, w: &mut Writer) {
        write_option(w, self.frame.as_ref(), write_frame);
        w.u32(self.areas.len() as u32);
        for area in &self.areas {
            for part in [area.x, area.y, area.w, area.h, area.from.0, area.from.1] {
                w.u32(part);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let frame = read_option(r, read_frame)?;
        let count = r.u32()? as usize;
        if count > MAX_REDRAWN_AREAS || (count == 0) != frame.is_none() {
            return Err(WebErrorCode::BadFrame);
        }
        let size = frame.map_or((0, 0), |frame| (frame.w, frame.h));
        let mut areas = Vec::with_capacity(count);
        for _ in 0..count {
            let area = RedrawnArea {
                x: r.u32()?,
                y: r.u32()?,
                w: r.u32()?,
                h: r.u32()?,
                from: (r.u32()?, r.u32()?),
            };
            // How large the picture is only the shell knows.
            if !area.fits((u32::MAX, u32::MAX), size) {
                return Err(WebErrorCode::BadFrame);
            }
            areas.push(area);
        }
        Ok(Self { frame, areas })
    }
}

impl SceneRequest {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Inspect => w.u8(1),
            Self::HitTest {
                page_or_slide,
                point,
            } => {
                w.u8(2);
                w.u64(*page_or_slide);
                point.write(w);
            }
            Self::RenderSlide {
                slide,
                long_edge,
                thumbnail,
            } => {
                w.u8(3);
                w.u64(*slide);
                w.u32(*long_edge);
                w.bool(*thumbnail);
            }
            Self::RenderPage {
                page,
                x,
                y,
                w: width,
                h: height,
                scale,
                font_epoch,
                trial,
            } => {
                w.u8(if trial.is_some() { 10 } else { 4 });
                w.u32(*page);
                w.i32(*x);
                w.i32(*y);
                w.u32(*width);
                w.u32(*height);
                w.u32(*scale);
                w.u32(*font_epoch);
                if let Some(trial) = trial {
                    trial.write(w);
                }
            }
            Self::RenderTile {
                page,
                view,
                picture,
            } => {
                w.u8(12);
                w.u32(*page);
                write_viewport(w, view);
                w.u32(*picture);
            }
            Self::Redraw(ask) => {
                w.u8(13);
                w.u32(ask.page);
                write_viewport(w, &ask.view);
                w.u32(ask.base);
                w.u32(ask.picture);
                write_option(w, ask.trial.as_ref(), |w, trial| trial.write(w));
            }
            Self::SlideDetail { slide } => {
                w.u8(5);
                w.u64(*slide);
            }
            Self::EditText(target) => {
                w.u8(6);
                write_opt_target(w, *target);
            }
            Self::Face(family) => {
                w.u8(7);
                w.u8(family.wire());
            }
            Self::BoldFace(family) => {
                w.u8(9);
                w.u8(family.wire());
            }
            Self::Losses { rtl } => {
                w.u8(8);
                w.bool(*rtl);
            }
            Self::Line(ask) => {
                w.u8(11);
                ask.write(w);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => Self::Inspect,
            2 => Self::HitTest {
                page_or_slide: r.u64()?,
                point: ScenePoint::read(r)?,
            },
            3 => {
                let slide = r.u64()?;
                let long_edge = r.u32()?;
                let thumbnail = r.bool()?;
                if long_edge == 0 || long_edge > MAX_SLIDE_LONG_EDGE {
                    return Err(WebErrorCode::Limit);
                }
                Self::RenderSlide {
                    slide,
                    long_edge,
                    thumbnail,
                }
            }
            tag @ (4 | 10) => {
                let page = r.u32()?;
                let x = r.i32()?;
                let y = r.i32()?;
                let w = r.u32()?;
                let h = r.u32()?;
                let scale = r.u32()?;
                let font_epoch = r.u32()?;
                if scale == 0 {
                    return Err(WebErrorCode::BadFrame);
                }
                super::frame::checked_rgba_len(w, h)?;
                Self::RenderPage {
                    page,
                    x,
                    y,
                    w,
                    h,
                    scale,
                    font_epoch,
                    trial: match tag {
                        10 => Some(Box::new(SceneTrial::read(r)?)),
                        _ => None,
                    },
                }
            }
            5 => Self::SlideDetail { slide: r.u64()? },
            6 => Self::EditText(read_opt_target(r)?),
            7 => Self::Face(FaceFamily::from_wire(r.u8()?)?),
            8 => Self::Losses { rtl: r.bool()? },
            9 => Self::BoldFace(FaceFamily::from_wire(r.u8()?)?),
            11 => Self::Line(LineAsk::read(r)?),
            12 => Self::RenderTile {
                page: r.u32()?,
                view: read_viewport(r)?,
                picture: r.u32()?,
            },
            13 => Self::Redraw(Box::new(Redraw {
                page: r.u32()?,
                view: read_viewport(r)?,
                base: r.u32()?,
                picture: r.u32()?,
                trial: read_option(r, |r| SceneTrial::read(r).map(Box::new))?,
            })),
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Summary of one diagram node for the shell outline and drag overlay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagramNodeSummary {
    pub id: u64,
    pub kind: DiagramNodeKind,
    /// A group without a label, which has no place for one.
    pub mute: bool,
    pub bounds: SceneRect,
    pub angle: SceneAngle,
    pub label: String,
    pub rtl: Option<bool>,
    pub locked: bool,
    pub look: DiagramLook,
}

/// Summary of one diagram connector with resolved live points.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagramEdgeSummary {
    pub id: u64,
    pub from: Option<(u64, ScenePort)>,
    pub to: Option<(u64, ScenePort)>,
    pub points: Vec<ScenePoint>,
    pub label: String,
    pub rtl: Option<bool>,
    pub orthogonal: bool,
    pub look: DiagramLook,
}

/// Summary of one diagram page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagramPageSummary {
    pub index: u32,
    pub name: String,
    pub width_bits: u32,
    pub height_bits: u32,
    /// The file has a label of a group that is not shown.
    pub hides_a_label: bool,
    pub nodes: Vec<DiagramNodeSummary>,
    pub edges: Vec<DiagramEdgeSummary>,
}

impl DiagramPageSummary {
    pub fn width(&self) -> f32 {
        f32::from_bits(self.width_bits)
    }

    pub fn height(&self) -> f32 {
        f32::from_bits(self.height_bits)
    }
}

/// Bounded summary of an open Rosoom diagram.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagramSummary {
    pub rev: u32,
    pub format: LocalFormat,
    pub editable: bool,
    pub import_simplified: bool,
    pub partial: bool,
    /// Why the engine cannot edit it, in English and in Arabic. Empty when it can, and
    /// when it does not say.
    pub view_only: [String; 2],
    pub can_undo: bool,
    pub can_redo: bool,
    pub dirty: bool,
    /// Too large to edit here: opened for viewing only, with what could be shown.
    pub too_large: bool,
    pub pages: Vec<DiagramPageSummary>,
}

/// What an object of a slide is, in the two languages of the page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectName {
    pub en: String,
    pub ar: String,
}

impl ObjectName {
    fn write(&self, w: &mut Writer) {
        w.str(&self.en);
        w.str(&self.ar);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            en: r.string(MAX_SCENE_NAME_BYTES)?,
            ar: r.string(MAX_SCENE_NAME_BYTES)?,
        })
    }
}

/// Summary of one shape on a Shara2e7 slide.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlideShapeSummary {
    pub id: u64,
    pub bounds: SceneRect,
    pub angle: SceneAngle,
    pub text: String,
    pub rtl: bool,
    pub editable: bool,
    /// Set for a line, which goes from one corner of its box to the other: `true` when
    /// it rises, from the bottom left to the top right.
    pub line: Option<bool>,
    /// How it looks, when that can be changed.
    pub look: Option<Look>,
    /// What to call it, when it has no text that does.
    pub name: Option<ObjectName>,
}

/// `point` is no further than `reach` from the line between `a` and `b`.
pub fn is_near_line(point: (f32, f32), a: (f32, f32), b: (f32, f32), reach: f32) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (px, py) = (point.0 - a.0, point.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let along = if len2 > 0.0 {
        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (x, y) = (px - along * dx, py - along * dy);
    x * x + y * y <= reach * reach
}

/// Lightweight metadata for one Shara2e7 slide carried in [`DeckSummary`].
///
/// Bulk notes and shape text are intentionally excluded here so decks with up to
/// 512 slides and large notes always stay well below the 256 KiB header cap.
/// Fetch per-slide notes and shapes on demand via [`SceneRequest::SlideDetail`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlideSummary {
    pub id: u64,
    pub index: u32,
    pub hidden: bool,
    pub title: String,
    pub rtl: bool,
    pub has_notes: bool,
    pub shape_count: u32,
}

/// Full per-slide payload fetched on demand via [`SceneRequest::SlideDetail`].
/// Notes stay strictly inside presenter/editor state and never cross to `/#audience`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlideDetail {
    pub id: u64,
    pub index: u32,
    pub hidden: bool,
    pub title: String,
    pub rtl: bool,
    pub notes: String,
    pub shapes: Vec<SlideShapeSummary>,
}

/// Bounded summary of an open Shara2e7 deck.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeckSummary {
    pub rev: u32,
    pub format: LocalFormat,
    pub editing: bool,
    pub flattened: bool,
    pub truncated: bool,
    pub simplified_conversion: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub dirty: bool,
    pub width_bits: u32,
    pub height_bits: u32,
    pub slides: Vec<SlideSummary>,
}

impl DeckSummary {
    pub fn width(&self) -> f32 {
        f32::from_bits(self.width_bits)
    }

    pub fn height(&self) -> f32 {
        f32::from_bits(self.height_bits)
    }
}

/// Scene-specific replies carried in `Reply::Scene`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SceneReply {
    Diagram(DiagramSummary),
    Deck(DeckSummary),
    Hit(Option<SceneTarget>),
    SlideDetail(SlideDetail),
    /// Answer to [`SceneRequest::EditText`].
    TextStyle(Option<TextStyle>),
    /// Answer to [`SceneRequest::Losses`]: one a line, and empty when nothing is lost.
    Losses(String),
    /// Answer to [`SceneRequest::Line`]. `None` when it is not there, or is locked.
    Line(Option<Box<LineView>>),
    /// Answer to [`SceneRequest::Redraw`]. `None`: the whole picture has to be drawn again.
    Redrawn(Option<Redrawn>),
}

impl SceneReply {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Diagram(summary) => {
                w.u8(1);
                w.u32(summary.rev);
                w.u8(super::frame::format_tag(summary.format));
                w.bool(summary.editable);
                w.bool(summary.import_simplified);
                w.bool(summary.partial);
                for why in &summary.view_only {
                    w.str(why);
                }
                w.bool(summary.can_undo);
                w.bool(summary.can_redo);
                w.bool(summary.dirty);
                w.bool(summary.too_large);
                w.u32(summary.pages.len() as u32);
                let mut looks = LookRun::default();
                for page in &summary.pages {
                    w.u32(page.index);
                    w.str(&page.name);
                    w.u32(page.width_bits);
                    w.u32(page.height_bits);
                    w.bool(page.hides_a_label);
                    w.u32(page.nodes.len() as u32);
                    for node in &page.nodes {
                        w.u64(node.id);
                        w.u8(node.kind.wire());
                        w.bool(node.mute);
                        node.bounds.write(w);
                        node.angle.write(w);
                        w.str(&node.label);
                        write_opt_bool(w, node.rtl);
                        w.bool(node.locked);
                        looks.write(w, node.look);
                    }
                    w.u32(page.edges.len() as u32);
                    for edge in &page.edges {
                        w.u64(edge.id);
                        write_opt_port(w, edge.from);
                        write_opt_port(w, edge.to);
                        w.u32(edge.points.len() as u32);
                        for pt in &edge.points {
                            pt.write(w);
                        }
                        w.str(&edge.label);
                        write_opt_bool(w, edge.rtl);
                        w.bool(edge.orthogonal);
                        looks.write(w, edge.look);
                    }
                }
            }
            Self::Deck(summary) => {
                w.u8(2);
                w.u32(summary.rev);
                w.u8(super::frame::format_tag(summary.format));
                w.bool(summary.editing);
                w.bool(summary.flattened);
                w.bool(summary.truncated);
                w.bool(summary.simplified_conversion);
                w.bool(summary.can_undo);
                w.bool(summary.can_redo);
                w.bool(summary.dirty);
                w.u32(summary.width_bits);
                w.u32(summary.height_bits);
                w.u32(summary.slides.len() as u32);
                for slide in &summary.slides {
                    w.u64(slide.id);
                    w.u32(slide.index);
                    w.bool(slide.hidden);
                    w.str(&slide.title);
                    w.bool(slide.rtl);
                    w.bool(slide.has_notes);
                    w.u32(slide.shape_count);
                }
            }
            Self::Hit(target) => {
                w.u8(3);
                write_opt_target(w, *target);
            }
            Self::TextStyle(style) => {
                w.u8(5);
                w.bool(style.is_some());
                if let Some(style) = style {
                    style.write(w);
                }
            }
            Self::Losses(losses) => {
                w.u8(6);
                w.str(losses);
            }
            Self::Line(view) => {
                w.u8(7);
                write_option(w, view.as_ref(), |w, view| view.write(w));
            }
            Self::Redrawn(redrawn) => {
                w.u8(8);
                write_option(w, redrawn.as_ref(), |w, redrawn| redrawn.write(w));
            }
            Self::SlideDetail(detail) => {
                w.u8(4);
                w.u64(detail.id);
                w.u32(detail.index);
                w.bool(detail.hidden);
                w.str(&detail.title);
                w.bool(detail.rtl);
                w.str(&detail.notes);
                w.u32(detail.shapes.len() as u32);
                for shape in &detail.shapes {
                    w.u64(shape.id);
                    shape.bounds.write(w);
                    shape.angle.write(w);
                    w.str(&shape.text);
                    w.bool(shape.rtl);
                    w.bool(shape.editable);
                    write_opt_bool(w, shape.line);
                    write_option(w, shape.look.as_ref(), |w, look| look.write(w));
                    write_option(w, shape.name.as_ref(), |w, name| name.write(w));
                }
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(match r.u8()? {
            1 => {
                let rev = r.u32()?;
                let format = super::frame::format_from(r.u8()?)?;
                let editable = r.bool()?;
                let import_simplified = r.bool()?;
                let partial = r.bool()?;
                let view_only = [
                    r.string(MAX_SCENE_LABEL_BYTES)?,
                    r.string(MAX_SCENE_LABEL_BYTES)?,
                ];
                let can_undo = r.bool()?;
                let can_redo = r.bool()?;
                let dirty = r.bool()?;
                let too_large = r.bool()?;
                let page_len = r.u32()? as usize;
                if page_len > MAX_DIAGRAM_PAGES {
                    return Err(WebErrorCode::Limit);
                }
                let mut pages = Vec::with_capacity(page_len);
                let mut looks = LookRun::default();
                for _ in 0..page_len {
                    let index = r.u32()?;
                    let name = r.string(MAX_SCENE_NAME_BYTES)?;
                    let width_bits = read_positive_dim_bits(r)?;
                    let height_bits = read_positive_dim_bits(r)?;
                    let hides_a_label = r.bool()?;
                    let node_len = r.u32()? as usize;
                    if node_len > MAX_SUMMARY_NODES {
                        return Err(WebErrorCode::Limit);
                    }
                    let mut nodes = Vec::with_capacity(node_len);
                    for _ in 0..node_len {
                        nodes.push(DiagramNodeSummary {
                            id: r.u64()?,
                            kind: DiagramNodeKind::from_wire(r.u8()?)?,
                            mute: r.bool()?,
                            bounds: SceneRect::read(r)?,
                            angle: SceneAngle::read(r)?,
                            label: r.string(MAX_SCENE_LABEL_BYTES)?,
                            rtl: read_opt_bool(r)?,
                            locked: r.bool()?,
                            look: looks.read(r)?,
                        });
                    }
                    let edge_len = r.u32()? as usize;
                    if edge_len > MAX_SUMMARY_EDGES {
                        return Err(WebErrorCode::Limit);
                    }
                    let mut edges = Vec::with_capacity(edge_len);
                    for _ in 0..edge_len {
                        let id = r.u64()?;
                        let from = read_opt_port(r)?;
                        let to = read_opt_port(r)?;
                        let pts_len = r.u32()? as usize;
                        if pts_len > MAX_EDGE_POINTS {
                            return Err(WebErrorCode::Limit);
                        }
                        let mut points = Vec::with_capacity(pts_len);
                        for _ in 0..pts_len {
                            points.push(ScenePoint::read(r)?);
                        }
                        let label = r.string(MAX_SCENE_LABEL_BYTES)?;
                        let rtl = read_opt_bool(r)?;
                        let orthogonal = r.bool()?;
                        let look = looks.read(r)?;
                        edges.push(DiagramEdgeSummary {
                            id,
                            from,
                            to,
                            points,
                            label,
                            rtl,
                            orthogonal,
                            look,
                        });
                    }
                    pages.push(DiagramPageSummary {
                        index,
                        name,
                        width_bits,
                        height_bits,
                        hides_a_label,
                        nodes,
                        edges,
                    });
                }
                Self::Diagram(DiagramSummary {
                    rev,
                    format,
                    editable,
                    import_simplified,
                    partial,
                    view_only,
                    can_undo,
                    can_redo,
                    dirty,
                    too_large,
                    pages,
                })
            }
            2 => {
                let rev = r.u32()?;
                let format = super::frame::format_from(r.u8()?)?;
                let editing = r.bool()?;
                let flattened = r.bool()?;
                let truncated = r.bool()?;
                let simplified_conversion = r.bool()?;
                let can_undo = r.bool()?;
                let can_redo = r.bool()?;
                let dirty = r.bool()?;
                let width_bits = read_positive_dim_bits(r)?;
                let height_bits = read_positive_dim_bits(r)?;
                let slide_len = r.u32()? as usize;
                if slide_len > MAX_DECK_SLIDES {
                    return Err(WebErrorCode::Limit);
                }
                let mut slides = Vec::with_capacity(slide_len);
                for _ in 0..slide_len {
                    let id = r.u64()?;
                    let index = r.u32()?;
                    let hidden = r.bool()?;
                    let title = r.string(MAX_SCENE_NAME_BYTES)?;
                    let rtl = r.bool()?;
                    let has_notes = r.bool()?;
                    let shape_count = r.u32()?;
                    slides.push(SlideSummary {
                        id,
                        index,
                        hidden,
                        title,
                        rtl,
                        has_notes,
                        shape_count,
                    });
                }
                Self::Deck(DeckSummary {
                    rev,
                    format,
                    editing,
                    flattened,
                    truncated,
                    simplified_conversion,
                    can_undo,
                    can_redo,
                    dirty,
                    width_bits,
                    height_bits,
                    slides,
                })
            }
            3 => Self::Hit(read_opt_target(r)?),
            5 => Self::TextStyle(if r.bool()? {
                Some(TextStyle::read(r)?)
            } else {
                None
            }),
            6 => Self::Losses(r.string(MAX_LOSSES_BYTES)?),
            7 => Self::Line(read_option(r, |r| LineView::read(r).map(Box::new))?),
            8 => Self::Redrawn(read_option(r, Redrawn::read)?),
            4 => {
                let id = r.u64()?;
                let index = r.u32()?;
                let hidden = r.bool()?;
                let title = r.string(MAX_SCENE_NAME_BYTES)?;
                let rtl = r.bool()?;
                let notes = r.string(MAX_SLIDE_NOTES_BYTES)?;
                let shape_len = r.u32()? as usize;
                if shape_len > MAX_SUMMARY_SHAPES {
                    return Err(WebErrorCode::Limit);
                }
                let mut shapes = Vec::with_capacity(shape_len);
                for _ in 0..shape_len {
                    shapes.push(SlideShapeSummary {
                        id: r.u64()?,
                        bounds: SceneRect::read(r)?,
                        angle: SceneAngle::read(r)?,
                        text: r.string(MAX_SLIDE_TEXT_BYTES)?,
                        rtl: r.bool()?,
                        editable: r.bool()?,
                        line: read_opt_bool(r)?,
                        look: read_option(r, Look::read)?,
                        name: read_option(r, ObjectName::read)?,
                    });
                }
                Self::SlideDetail(SlideDetail {
                    id,
                    index,
                    hidden,
                    title,
                    rtl,
                    notes,
                    shapes,
                })
            }
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// Lifecycle state of Shara2e7 presenter mode.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PresentState {
    #[default]
    Editing,
    Starting,
    Live,
    Paused,
    Recovering,
    Ended,
}

impl PresentState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Editing => "editing",
            Self::Starting => "starting",
            Self::Live => "live",
            Self::Paused => "paused",
            Self::Recovering => "recovering",
            Self::Ended => "ended",
        }
    }
}

/// Strictly minimal event sent across the same-origin audience `MessageChannel`.
///
/// By construction, this DTO carries NO speaker notes, NO source document bytes,
/// NO edit capabilities, NO exception text, NO URLs, and NO journal state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudienceEvent {
    Frame(FrameMeta),
    /// Black screen (`B` / `.`, pause, or worker fault).
    Blank,
    End,
    /// White screen (`W` / `,`, matching PowerPoint presenter controls).
    White,
}

impl AudienceEvent {
    /// Encode to a fixed-size binary frame for the dedicated audience `MessageChannel`.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Self::Frame(frame) => {
                w.u8(1);
                w.u32(frame.lease);
                w.i32(frame.x);
                w.i32(frame.y);
                w.u32(frame.w);
                w.u32(frame.h);
                w.u32(frame.stride);
                w.bool(frame.partial);
                w.u8(match frame.mode {
                    PixelMode::Bitmap => 1,
                    PixelMode::StraightRgba8 => 2,
                });
            }
            Self::Blank => w.u8(2),
            Self::End => w.u8(3),
            Self::White => w.u8(4),
        }
        w.into_bytes()
    }

    /// Decode a binary frame on the audience side, rejecting trailing bytes or malformed dimensions.
    pub fn decode(bytes: &[u8]) -> Result<Self, WebErrorCode> {
        if bytes.len() > 64 {
            return Err(WebErrorCode::BadFrame);
        }
        let mut r = Reader::new(bytes);
        let event = match r.u8()? {
            1 => {
                let frame = FrameMeta {
                    lease: r.u32()?,
                    x: r.i32()?,
                    y: r.i32()?,
                    w: r.u32()?,
                    h: r.u32()?,
                    stride: r.u32()?,
                    partial: r.bool()?,
                    mode: match r.u8()? {
                        1 => PixelMode::Bitmap,
                        2 => PixelMode::StraightRgba8,
                        _ => return Err(WebErrorCode::BadFrame),
                    },
                };
                let tight = super::frame::checked_rgba_len(frame.w, frame.h)? / frame.h;
                if frame.stride != tight {
                    return Err(WebErrorCode::BadFrame);
                }
                Self::Frame(frame)
            }
            2 => Self::Blank,
            3 => Self::End,
            4 => Self::White,
            _ => return Err(WebErrorCode::BadFrame),
        };
        r.finish()?;
        Ok(event)
    }
}

/// Strictly navigation-only intents sent from the focused `/#audience` window back to the
/// presenter over the verified `MessageChannel` port so hardware clickers and keyboards work
/// regardless of which window holds focus. Carries zero edit, notes, or source capabilities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudienceNavIntent {
    Next,
    Prev,
    First,
    Last,
    /// Jump to a 1-based visible slide number (e.g. `3` + `Enter`).
    Jump(u32),
    ToggleBlack,
    ToggleWhite,
    End,
}

impl AudienceNavIntent {
    pub fn encode(self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Self::Next => w.u8(1),
            Self::Prev => w.u8(2),
            Self::First => w.u8(3),
            Self::Last => w.u8(4),
            Self::Jump(n) => {
                w.u8(5);
                w.u32(n);
            }
            Self::ToggleBlack => w.u8(6),
            Self::ToggleWhite => w.u8(7),
            Self::End => w.u8(8),
        }
        w.into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WebErrorCode> {
        if bytes.is_empty() || bytes.len() > 8 {
            return Err(WebErrorCode::BadFrame);
        }
        let mut r = Reader::new(bytes);
        let intent = match r.u8()? {
            1 => Self::Next,
            2 => Self::Prev,
            3 => Self::First,
            4 => Self::Last,
            5 => {
                let n = r.u32()?;
                if n == 0 || n > MAX_DECK_SLIDES as u32 {
                    return Err(WebErrorCode::BadFrame);
                }
                Self::Jump(n)
            }
            6 => Self::ToggleBlack,
            7 => Self::ToggleWhite,
            8 => Self::End,
            _ => return Err(WebErrorCode::BadFrame),
        };
        r.finish()?;
        Ok(intent)
    }
}

/// Allowlisted fallback or warning reason emitted in S01-06 scene/presenter telemetry.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SceneFallbackReason {
    #[default]
    None,
    PopupDenied,
    FullscreenDenied,
    OriginMismatch,
    NonceMismatch,
    ChannelClosed,
    PopupClosed,
    WorkerTrap,
    EmptySequence,
    Simplified,
    Flattened,
    PartialRender,
}

impl SceneFallbackReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PopupDenied => "popup_denied",
            Self::FullscreenDenied => "fullscreen_denied",
            Self::OriginMismatch => "origin_mismatch",
            Self::NonceMismatch => "nonce_mismatch",
            Self::ChannelClosed => "channel_closed",
            Self::PopupClosed => "popup_closed",
            Self::WorkerTrap => "worker_trap",
            Self::EmptySequence => "empty_sequence",
            Self::Simplified => "simplified",
            Self::Flattened => "flattened",
            Self::PartialRender => "partial_render",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "popup_denied" => Some(Self::PopupDenied),
            "fullscreen_denied" => Some(Self::FullscreenDenied),
            "origin_mismatch" => Some(Self::OriginMismatch),
            "nonce_mismatch" => Some(Self::NonceMismatch),
            "channel_closed" => Some(Self::ChannelClosed),
            "popup_closed" => Some(Self::PopupClosed),
            "worker_trap" => Some(Self::WorkerTrap),
            "empty_sequence" => Some(Self::EmptySequence),
            "simplified" => Some(Self::Simplified),
            "flattened" => Some(Self::Flattened),
            "partial_render" => Some(Self::PartialRender),
            _ => None,
        }
    }
}

/// Allowlisted scene/presenter telemetry action names.
pub fn is_valid_scene_action(s: &str) -> bool {
    matches!(
        s,
        "open"
            | "new"
            | "move"
            | "resize"
            | "rotate"
            | "label"
            | "format"
            | "add_node"
            | "delete"
            | "connect"
            | "reorder"
            | "add_slide"
            | "duplicate_slide"
            | "delete_slide"
            | "move_slide"
            | "hide_slide"
            | "add_shape"
            | "notes"
            | "begin_edit"
            | "undo"
            | "redo"
            | "export_vsdx"
            | "export_drawio"
            | "export_svg"
            | "export_pptx"
            | "present_start"
            | "present_next"
            | "present_prev"
            | "present_pause"
            | "present_resume"
            | "present_blank"
            | "present_end"
            | "present_recover"
            | "apply_layout"
            | "master"
            | "theme"
            | "layer"
            | "pool"
            | "lane"
            | "arrange"
    )
}

fn write_opt_bool(w: &mut Writer, v: Option<bool>) {
    w.u8(match v {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    });
}

fn read_opt_bool(r: &mut Reader<'_>) -> Result<Option<bool>, WebErrorCode> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(false)),
        2 => Ok(Some(true)),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn write_opt_target(w: &mut Writer, v: Option<SceneTarget>) {
    match v {
        None => w.u8(0),
        Some(target) => {
            w.u8(1);
            target.write(w);
        }
    }
}

fn read_opt_target(r: &mut Reader<'_>) -> Result<Option<SceneTarget>, WebErrorCode> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(SceneTarget::read(r)?)),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn write_opt_u64(w: &mut Writer, v: Option<u64>) {
    match v {
        None => w.u8(0),
        Some(val) => {
            w.u8(1);
            w.u64(val);
        }
    }
}

fn read_opt_u64(r: &mut Reader<'_>) -> Result<Option<u64>, WebErrorCode> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some(r.u64()?)),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn write_opt_port(w: &mut Writer, v: Option<(u64, ScenePort)>) {
    match v {
        None => w.u8(0),
        Some((node, port)) => {
            w.u8(1);
            w.u64(node);
            port.write(w);
        }
    }
}

fn read_opt_port(r: &mut Reader<'_>) -> Result<Option<(u64, ScenePort)>, WebErrorCode> {
    match r.u8()? {
        0 => Ok(None),
        1 => Ok(Some((r.u64()?, ScenePort::read(r)?))),
        _ => Err(WebErrorCode::BadFrame),
    }
}

fn read_canonical_coord_bits(r: &mut Reader<'_>) -> Result<u32, WebErrorCode> {
    let bits = r.u32()?;
    let val = f32::from_bits(bits);
    if !val.is_finite() || val.abs() > MAX_SCENE_COORD || bits != canonical_f32_bits(val) {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(bits)
}

fn read_positive_dim_bits(r: &mut Reader<'_>) -> Result<u32, WebErrorCode> {
    let bits = r.u32()?;
    let val = f32::from_bits(bits);
    if !val.is_finite() || val <= 0.0 || val > MAX_SCENE_COORD || bits != canonical_f32_bits(val) {
        return Err(WebErrorCode::BadFrame);
    }
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::detect_local_format;
    use crate::web::frame::{
        Attachment, Command, Envelope, FrameMeta, Op, PixelMode, Reply, Request, PROTOCOL_VERSION,
    };
    use crate::web::look::{FontName, Letters};
    use crate::web::{LocalFormat, WebEngine, DEFAULT_SESSION_MEMORY_ALLOWANCE};

    fn roundtrip_request(body: Request) -> Request {
        let env = Envelope {
            v: PROTOCOL_VERSION,
            session: [7u8; 16],
            generation: 1,
            request: 2,
            rev: 3,
            view: 4,
            body,
        };
        let encoded = env.encode().expect("encode request");
        Envelope::<Request>::decode(&encoded)
            .expect("decode request")
            .body
    }

    #[test]
    fn text_limits_match_what_the_worker_accepts() {
        let node = SceneTarget::Node { page: 0, node: 1 };
        let shape = SceneTarget::Shape { slide: 1, shape: 2 };
        let label = |target, len| SceneOp::Label {
            target,
            text: "x".repeat(len),
            rtl: None,
        };
        let notes = |len| SceneOp::Notes {
            slide: 1,
            text: "x".repeat(len),
        };
        for (fits, too_long) in [
            (
                label(node, MAX_SCENE_LABEL_BYTES),
                label(node, MAX_SCENE_LABEL_BYTES + 1),
            ),
            (
                label(shape, MAX_SLIDE_TEXT_BYTES),
                label(shape, MAX_SLIDE_TEXT_BYTES + 1),
            ),
            (
                notes(MAX_SLIDE_NOTES_BYTES),
                notes(MAX_SLIDE_NOTES_BYTES + 1),
            ),
        ] {
            assert!(fits.is_within_limits());
            assert!(!too_long.is_within_limits());
            let request = |op| {
                Request::Apply(Op {
                    id: [1; 16],
                    command: Command::SceneOp(op),
                })
            };
            assert_eq!(roundtrip_request(request(fits.clone())), request(fits));
        }
        assert!(SceneOp::Undo.is_within_limits());
    }

    #[test]
    fn a_look_and_every_change_of_it_arrive_as_they_were_sent() {
        let target = SceneTarget::Shape { slide: 1, shape: 2 };
        let request = |change| {
            Request::Apply(Op {
                id: [1; 16],
                command: Command::SceneOp(SceneOp::Format { target, change }),
            })
        };
        let look = Look {
            font: Some("Arial".into()),
            arabic_font: Some(String::new()),
            size: 185,
            sizes: true,
            bold: None,
            italic: Some(true),
            underline: Some(false),
            color: None,
            side: Some(TextSide::Justify),
            fill: Some([1, 2, 3]),
            fill_kind: Some(crate::web::look::FillKind::Gradient),
            outline: None,
            outline_width: 0,
            connector: false,
        };
        let mut now = look.clone();
        for change in [
            LookChange::Font("خط الرقعة".into()),
            LookChange::ArabicFont("Amiri".into()),
            LookChange::Size(4_000),
            LookChange::Bold(true),
            LookChange::Italic(false),
            LookChange::Underline(true),
            LookChange::Color([255, 0, 7]),
            LookChange::Side(TextSide::Center),
            LookChange::Fill(None),
            LookChange::Fill(Some([9, 8, 7])),
            LookChange::Outline(Some([4, 5, 6])),
            LookChange::LineWidth(10),
            LookChange::LineWidth(6_400),
            LookChange::Outline(None),
            LookChange::Font(String::new()),
            LookChange::Size(40),
        ] {
            assert!(change.is_valid());
            assert_eq!(
                roundtrip_request(request(change.clone())),
                request(change.clone())
            );
            let next = now.with(&change);
            assert_ne!(next, now, "{change:?}");
            assert_eq!(next.with(&change), next, "{change:?}");
            now = next;
        }
        assert_eq!((now.size, now.sizes, now.fill_kind), (40, false, None));
        for change in [LookChange::Dashed(true), LookChange::Dashed(false)] {
            assert_eq!(
                roundtrip_request(request(change.clone())),
                request(change.clone())
            );
            assert_eq!(now.with(&change), now, "not on a slide");
        }
        // Without an outline there is no width to change.
        let width = LookChange::LineWidth(300);
        assert_eq!(now.with(&width), now);
        // A connector has only the colour and the width of its line.
        let line = Look::of_connector(Some(([4, 5, 6], 75)));
        let ink = LookChange::Outline(Some([7, 5, 6]));
        assert_eq!(
            line.with(&width),
            Look::of_connector(Some(([4, 5, 6], 300)))
        );
        assert_eq!(line.with(&ink), Look::of_connector(Some(([7, 5, 6], 75))));
        assert_eq!(
            line.with(&LookChange::Outline(None)),
            Look::of_connector(None)
        );
        for change in [
            LookChange::Fill(Some([1, 2, 3])),
            LookChange::Bold(true),
            LookChange::Size(200),
            LookChange::SizeStep(true),
        ] {
            assert!(!line.changes_with(&change), "{change:?}");
        }
        for larger in [true, false] {
            let step = LookChange::SizeStep(larger);
            assert_eq!(roundtrip_request(request(step.clone())), request(step));
        }
        for change in [
            LookChange::Font("a\nb".into()),
            LookChange::ArabicFont("x".repeat(129)),
            LookChange::Size(39),
            LookChange::Size(4_001),
            LookChange::LineWidth(9),
            LookChange::LineWidth(6_401),
        ] {
            let op = SceneOp::Format {
                target,
                change: change.clone(),
            };
            assert!(!op.is_within_limits(), "{change:?}");
            let mut w = Writer::new();
            op.write(&mut w);
            assert!(SceneOp::read(&mut Reader::new(&w.into_bytes())).is_err());
        }

        let shape = |look| SlideShapeSummary {
            id: 2,
            bounds: SceneRect::new(0.0, 0.0, 10.0, 10.0).unwrap(),
            angle: SceneAngle::new(0.0).unwrap(),
            text: "x".into(),
            rtl: false,
            editable: true,
            line: None,
            look,
            name: Some(ObjectName {
                en: "Rectangle".into(),
                ar: "مستطيل".into(),
            }),
        };
        let reply = Reply::Scene(SceneReply::SlideDetail(SlideDetail {
            id: 1,
            index: 0,
            hidden: false,
            title: String::new(),
            rtl: false,
            notes: String::new(),
            shapes: vec![
                shape(Some(look)),
                shape(None),
                SlideShapeSummary {
                    name: None,
                    ..shape(Some(line))
                },
            ],
        }));
        assert_eq!(roundtrip_reply(reply.clone()), reply);
    }

    #[test]
    fn a_step_in_size_never_goes_the_other_way() {
        use crate::web::look::stepped;
        for (size, up, down) in [
            (180, 200, 160),
            (185, 205, 165),
            (50, 70, 40),
            (40, 60, 40),
            (3_990, 4_000, 3_970),
            (4_000, 4_000, 3_980),
            // Sizes only a file can have.
            (10, 30, 10),
            (4_500, 4_500, 4_480),
        ] {
            assert_eq!((stepped(size, true), stepped(size, false)), (up, down));
        }
    }

    #[test]
    fn a_run_of_typing_is_the_same_as_one_change() {
        let place = TextPlace::On(SceneTarget::Node { page: 0, node: 1 });
        let edit = |now: &str, start: u32, end: u32, text: &str, join| TypedText {
            place,
            base: text_sum(now),
            start,
            end,
            text: text.into(),
            rtl: None,
            join,
            steps: 1,
        };
        // Letters, Backspace in and before them, a word put in their middle, and Delete
        // behind them.
        let start = "The بداية plan";
        let mut now = start.to_owned();
        let mut all: Option<TypedText> = None;
        for (at, to, text) in [
            (4, 4, "x"),
            (5, 5, "yz"),
            (6, 7, ""),
            (3, 5, ""),
            (3, 4, "abc"),
            (4, 5, "-"),
            (6, 8, "q"),
        ] {
            let join = if all.is_some() {
                TypeJoin::Run
            } else {
                TypeJoin::Step
            };
            let next = edit(&now, at, to, text, join);
            now = next.apply(&now).unwrap();
            all = Some(all.map_or(next.clone(), |old| old.then(&next).unwrap()));
        }
        let all = all.unwrap();
        assert_eq!(all.apply(start).unwrap(), now);
        assert_eq!((all.join, all.steps), (TypeJoin::Step, 7));

        // A change with a gap to the last one, of another step or of another text.
        let first = edit("long text", 0, 0, "a", TypeJoin::New);
        for join in [TypeJoin::New, TypeJoin::Step] {
            assert_eq!(first.then(&edit("along text", 1, 1, "b", join)), None);
        }
        assert_eq!(
            first.then(&edit("along text", 5, 5, "b", TypeJoin::Run)),
            None
        );
        let mut other = edit("along text", 1, 1, "b", TypeJoin::Run);
        assert!(first.then(&other).is_some());
        other.place = TextPlace::Notes(1);
        assert_eq!(first.then(&other), None);
    }

    #[test]
    fn typed_text_changes_only_the_text_it_was_typed_in() {
        let edit = |start, end, text: &str| TypedText {
            place: TextPlace::On(SceneTarget::Node { page: 0, node: 1 }),
            base: text_sum("بداية A"),
            start,
            end,
            text: text.into(),
            rtl: None,
            join: TypeJoin::Run,
            steps: 1,
        };
        // "بداية" is ten bytes.
        assert_eq!(edit(10, 10, "!").apply("بداية A").unwrap(), "بداية! A");
        assert_eq!(edit(0, 12, "").apply("بداية A").unwrap(), "");
        // Another text, half a letter, a place past the end and a text that grows too long.
        assert_eq!(
            edit(0, 0, "x").apply("بداية B"),
            Err(WebErrorCode::Conflict)
        );
        for (start, end) in [(1, 2), (12, 10), (12, 40)] {
            assert_eq!(
                edit(start, end, "x").apply("بداية A"),
                Err(WebErrorCode::Conflict)
            );
        }
        let long = "x".repeat(MAX_SCENE_LABEL_BYTES);
        assert_eq!(edit(0, 0, &long).apply("بداية A"), Err(WebErrorCode::Limit));
    }

    #[test]
    fn typed_text_and_its_style_roundtrip() {
        let shape = SceneTarget::Shape { slide: 7, shape: 9 };
        for place in [
            TextPlace::On(shape),
            TextPlace::On(SceneTarget::Edge { page: 1, edge: 3 }),
            TextPlace::Notes(7),
        ] {
            let request = Request::Apply(Op {
                id: [4; 16],
                command: Command::SceneOp(SceneOp::Type(TypedText {
                    place,
                    base: 5,
                    start: 1,
                    end: 2,
                    text: "سطر\nline".into(),
                    rtl: Some(true),
                    join: TypeJoin::Step,
                    steps: 7,
                })),
            });
            assert_eq!(roundtrip_request(request.clone()), request);
        }
        for target in [None, Some(shape)] {
            let request = Request::Scene(SceneRequest::EditText(target));
            assert_eq!(roundtrip_request(request.clone()), request);
        }
        for family in FaceFamily::ALL {
            for face in [SceneRequest::Face(family), SceneRequest::BoldFace(family)] {
                let request = Request::Scene(face);
                assert_eq!(roundtrip_request(request.clone()), request);
            }
        }
        let bounds = SceneRect::new(10.0, 20.0, 300.0, 40.0).unwrap();
        let angle = SceneAngle::new(30.0).unwrap();
        let mut style = TextStyle::new(shape, bounds, angle, 24.0).unwrap();
        style.color = [1, 2, 3, 4];
        style.side = TextSide::Justify;
        style.stand = TextStand::Bottom;
        style.underline = true;
        for style in [None, Some(style)] {
            let reply = Reply::Scene(SceneReply::TextStyle(style));
            assert_eq!(roundtrip_reply(reply.clone()), reply);
        }
        assert!(TextStyle::new(shape, bounds, angle, 0.0).is_err());
        let request = Request::Scene(SceneRequest::Losses { rtl: true });
        assert_eq!(roundtrip_request(request.clone()), request);
        let reply = Reply::Scene(SceneReply::Losses("• وحدات الماكرو".into()));
        assert_eq!(roundtrip_reply(reply.clone()), reply);
    }

    #[test]
    fn the_looks_of_a_diagram_arrive_and_equal_ones_take_one_byte() {
        let look = DiagramLook {
            color: [1, 2, 3],
            auto_color: true,
            dark_paper: true,
            colors: true,
            fill: Some([4, 5, 6]),
            outline: Some([7, 8, 9]),
            width: 150,
            dashed: false,
            locked: false,
            letters: Some(Letters {
                font: Some(FontName::new("خط الرقعة")),
                size: 120,
                sizes: true,
                bold: Some(true),
                italic: None,
                underline: Some(false),
                side: Some(TextSide::Right),
            }),
        };
        let line = DiagramLook {
            fill: None,
            dashed: true,
            locked: true,
            ..look
        };
        let node = |id, look| DiagramNodeSummary {
            id,
            kind: DiagramNodeKind::Ellipse,
            bounds: SceneRect::new(0.0, 0.0, 10.0, 10.0).unwrap(),
            angle: SceneAngle::new(0.0).unwrap(),
            label: "x".into(),
            rtl: None,
            locked: false,
            mute: false,
            look,
        };
        let reply = |looks: [DiagramLook; 3]| {
            Reply::Scene(SceneReply::Diagram(DiagramSummary {
                rev: 1,
                format: LocalFormat::Drawio,
                editable: true,
                can_undo: false,
                can_redo: false,
                partial: false,
                import_simplified: false,
                dirty: false,
                too_large: false,
                view_only: Default::default(),
                pages: vec![DiagramPageSummary {
                    index: 0,
                    hides_a_label: false,
                    name: "x".into(),
                    width_bits: 960.0f32.to_bits(),
                    height_bits: 540.0f32.to_bits(),
                    nodes: vec![node(1, looks[0]), node(2, looks[1])],
                    edges: vec![DiagramEdgeSummary {
                        id: 3,
                        from: None,
                        to: None,
                        points: Vec::new(),
                        label: String::new(),
                        rtl: None,
                        orthogonal: false,
                        look: looks[2],
                    }],
                }],
            }))
        };
        let size = |body: Reply| {
            let mut w = Writer::new();
            let Reply::Scene(scene) = &body else {
                unreachable!()
            };
            scene.write(&mut w);
            w.into_bytes().len()
        };
        let plain = DiagramLook::default();
        for looks in [
            [plain; 3],
            [look; 3],
            [look, plain, line],
            [plain, look, look],
        ] {
            assert_eq!(roundtrip_reply(reply(looks)), reply(looks));
        }
        let one = size(reply([look, look, look])) - size(reply([plain; 3]));
        let two = size(reply([look, look, line])) - size(reply([look; 3]));
        // Two colours that may be missing, one that may not, a number and four marks. Then
        // the letters: a name behind its length, a size, whether there are more, three styles of
        // which one is not told, and a side.
        let letters = 1 + (1 + 4 + "خط الرقعة".len()) + 4 + 1 + (2 + 1 + 2) + 2;
        assert_eq!(
            (one, two),
            (3 + 4 + 4 + 4 + 4 + letters, 3 + 1 + 4 + 4 + 4 + letters)
        );
    }

    #[test]
    fn the_letters_of_a_label_take_what_the_engine_can_do() {
        let label = Letters {
            font: None,
            size: 120,
            sizes: false,
            bold: None,
            italic: Some(true),
            underline: Some(false),
            side: Some(TextSide::Left),
        };
        let look = |letters| DiagramLook {
            letters,
            ..DiagramLook::default()
        };
        let (shape, bare) = (look(Some(label)), look(None));
        // A connector, or the name under an icon.
        let placed = look(Some(Letters {
            side: None,
            ..label
        }));
        let several = look(Some(Letters {
            sizes: true,
            ..label
        }));
        let node = Some(DiagramNodeKind::Rectangle);
        for change in [
            LookChange::Font("Carlito".into()),
            LookChange::Size(2_560),
            LookChange::Bold(true),
            LookChange::Italic(false),
            LookChange::Underline(true),
        ] {
            for (kind, look) in [(node, shape), (None, placed), (node, several)] {
                assert!(look.takes(kind, &change), "{change:?}");
                let next = look.with(&change);
                assert_ne!(next, look, "{change:?}");
                assert_eq!(next.with(&change), next, "{change:?}");
                let locked = DiagramLook {
                    locked: true,
                    ..look
                };
                assert!(!locked.takes(kind, &change), "{change:?}");
            }
            assert!(!bare.takes(node, &change), "{change:?}");
            assert_eq!(bare.with(&change), bare, "{change:?}");
        }
        for change in [
            LookChange::Size(2_570),
            LookChange::Font(String::new()),
            LookChange::Font("a;b".into()),
            LookChange::Font("x".repeat(97)),
            LookChange::ArabicFont("Amiri".into()),
            LookChange::Side(TextSide::Justify),
        ] {
            assert!(!shape.takes(node, &change), "{change:?}");
        }
        let right = LookChange::Side(TextSide::Right);
        assert!(shape.takes(node, &right) && !placed.takes(None, &right));
        let step = LookChange::SizeStep(true);
        assert!(shape.takes(node, &step) && !several.takes(node, &step));
        assert!(!shape.takes(None, &step), "the label of a connector");
        let size = |from, larger| {
            let letters = Letters {
                size: from,
                ..label
            };
            look(Some(letters))
                .with(&LookChange::SizeStep(larger))
                .letters
                .map(|letters| letters.size)
        };
        assert_eq!(size(120, true), Some(140));
        assert_eq!([size(2_550, true), size(2_560, true)], [Some(2_560); 2]);
        assert_eq!((size(50, false), size(10, false)), (Some(40), Some(10)));
        // A name that is too long keeps its start, and never breaks a letter.
        let long = "خ".repeat(65);
        assert_eq!(FontName::new(&long).as_str(), "خ".repeat(64));
        assert_eq!(FontName::new(&["a", &long].concat()).as_str().len(), 127);
    }

    #[test]
    fn one_look_for_several_objects_arrives_as_it_was_sent() {
        let many = |count: usize| SceneOp::FormatAll {
            targets: (0..count as u64)
                .map(|id| match id % 2 {
                    0 => SceneTarget::Node { page: 3, node: id },
                    _ => SceneTarget::Edge { page: 3, edge: id },
                })
                .collect(),
            change: LookChange::Bold(true),
        };
        for count in [1, 2, MAX_FORMAT_TARGETS] {
            let request = Request::Apply(Op {
                id: [1; 16],
                command: Command::SceneOp(many(count)),
            });
            assert!(many(count).is_within_limits());
            assert_eq!(roundtrip_request(request.clone()), request);
        }
        for count in [0, MAX_FORMAT_TARGETS + 1] {
            assert!(!many(count).is_within_limits());
            let mut w = Writer::new();
            many(count).write(&mut w);
            assert!(SceneOp::read(&mut Reader::new(&w.into_bytes())).is_err());
        }
    }

    /// An arrow key arrives with what it moves, and it moves nothing else.
    #[test]
    fn an_arrow_key_brings_what_it_moves() {
        use super::super::line::LineHold;
        let step = SceneDelta::new(10.0, 0.0).unwrap();
        let line = |act| {
            SceneOp::Line(LineMove {
                page: 0,
                edge: 9,
                hold: LineHold {
                    handle: None,
                    at: ScenePoint::new(5.0, 6.0).unwrap(),
                    rev: 7,
                },
                pixel: 65_536,
                act,
            })
        };
        let moved = |target| SceneOp::Move {
            target,
            delta: step,
        };
        let key = |arrow, repeats, moves| SceneOp::Press {
            key: KeyPress {
                arrow,
                repeats,
                at: u64::from(u32::MAX) + 5,
            },
            moves: Box::new(moves),
        };
        let node = moved(SceneTarget::Node { page: 0, node: 1 });
        let edge = moved(SceneTarget::Edge { page: 0, edge: 9 });
        for arrow in Arrow::ALL {
            for repeats in [false, true] {
                for moves in [node.clone(), edge.clone(), line(LineAct::Move(step))] {
                    let op = key(arrow, repeats, moves.clone());
                    assert_eq!(op.deed(), &moves);
                    assert_eq!((op.steps(), op.heap_bytes() > 0), (1, true));
                    let request = Request::Apply(Op {
                        id: [3; 16],
                        command: Command::SceneOp(op),
                    });
                    assert_eq!(roundtrip_request(request.clone()), request);
                }
            }
        }
        let bytes = |op: &SceneOp| {
            let mut w = Writer::new();
            op.write(&mut w);
            w.into_bytes()
        };
        let within = key(Arrow::Up, false, node.clone());
        for moves in [SceneOp::Undo, line(LineAct::Remove), within] {
            let bytes = bytes(&key(Arrow::Up, true, moves));
            assert!(SceneOp::read(&mut Reader::new(&bytes)).is_err());
        }
        let mut other = bytes(&key(Arrow::Down, true, node));
        assert!(SceneOp::read(&mut Reader::new(&other)).is_ok());
        other[1] = 4;
        assert!(SceneOp::read(&mut Reader::new(&other)).is_err());
    }

    fn roundtrip_reply(body: Reply) -> Reply {
        let env = Envelope {
            v: PROTOCOL_VERSION,
            session: [7u8; 16],
            generation: 1,
            request: 2,
            rev: 3,
            view: 4,
            body,
        };
        let encoded = env.encode().expect("encode reply");
        Envelope::<Reply>::decode(&encoded)
            .expect("decode reply")
            .body
    }

    #[test]
    fn scene_ops_and_requests_roundtrip_strictly() {
        let ops = [
            SceneOp::AddNode {
                page: 0,
                kind: DiagramNodeKind::RoundedRect,
                bounds: SceneRect::new(10.0, 20.0, 120.0, 60.0).unwrap(),
                label: "مُدْخَل A → ٢".into(),
                rtl: Some(true),
            },
            SceneOp::Move {
                target: SceneTarget::Node { page: 0, node: 42 },
                delta: SceneDelta::new(15.5, -8.25).unwrap(),
            },
            SceneOp::Resize {
                target: SceneTarget::Shape {
                    slide: 100,
                    shape: 200,
                },
                bounds: SceneRect::new(0.0, 0.0, 320.0, 180.0).unwrap(),
            },
            SceneOp::Rotate {
                target: SceneTarget::Node { page: 0, node: 42 },
                angle: SceneAngle::new(-90.0).unwrap(),
            },
            SceneOp::Connect {
                from: PortRef {
                    page: 0,
                    node: 2,
                    port: ScenePort::East,
                },
                to: PortRef {
                    page: 0,
                    node: 3,
                    port: ScenePort::West,
                },
                route: LineRoute::RightAngled,
                label: "تدفق".into(),
            },
            SceneOp::MoveSlide {
                slide: 99,
                to_index: 1,
            },
            SceneOp::Notes {
                slide: 99,
                text: "Private speaker notes".into(),
            },
            SceneOp::BeginDeckEdit,
            SceneOp::Undo,
            SceneOp::Redo,
        ];
        for (i, op) in ops.into_iter().enumerate() {
            let req = Request::Apply(Op {
                id: [i as u8 + 1; 16],
                command: Command::SceneOp(op),
            });
            assert_eq!(roundtrip_request(req.clone()), req);
        }

        let scene_reqs = [
            Request::Scene(SceneRequest::Inspect),
            Request::Scene(SceneRequest::HitTest {
                page_or_slide: 12,
                point: ScenePoint::new(120.0, 88.5).unwrap(),
            }),
            Request::Scene(SceneRequest::RenderSlide {
                slide: 12,
                long_edge: 960,
                thumbnail: false,
            }),
            Request::Scene(SceneRequest::RenderPage {
                page: 0,
                x: 0,
                y: 0,
                w: 800,
                h: 600,
                scale: 1 << 16,
                font_epoch: 1,
                trial: None,
            }),
            Request::Scene(SceneRequest::RenderTile {
                page: 3,
                view: Viewport {
                    x: -1920,
                    y: 1080,
                    w: 1920,
                    h: 1080,
                    scale: 5 << 15,
                    font_epoch: 2,
                },
                picture: 4,
            }),
            Request::Scene(SceneRequest::Redraw(Box::new(Redraw {
                page: 3,
                view: Viewport {
                    x: -1920,
                    y: 1080,
                    w: 7680,
                    h: 4320,
                    scale: 5 << 15,
                    font_epoch: 2,
                },
                base: 4,
                picture: 5,
                trial: Some(Box::new(SceneTrial::Edit(SceneOp::Move {
                    target: SceneTarget::Node { page: 3, node: 7 },
                    delta: SceneDelta::new(4.5, -8.0).unwrap(),
                }))),
            }))),
        ];
        for req in scene_reqs {
            assert_eq!(roundtrip_request(req.clone()), req);
        }
    }

    #[test]
    fn what_was_redrawn_lies_in_its_frame() {
        let area = |x, w, from| RedrawnArea {
            x,
            y: 40,
            w,
            h: 64,
            from: (from, 0),
        };
        let redrawn = |areas: Vec<RedrawnArea>| {
            Reply::Scene(SceneReply::Redrawn(Some(Redrawn {
                frame: Some(FrameMeta {
                    lease: 9,
                    x: 0,
                    y: 0,
                    w: 192,
                    h: 64,
                    stride: 192 * 4,
                    partial: false,
                    mode: PixelMode::StraightRgba8,
                }),
                areas,
            })))
        };
        let good = redrawn(vec![area(7000, 128, 0), area(20, 64, 128)]);
        assert_eq!(roundtrip_reply(good.clone()), good);
        assert_eq!(good.expected_attachment(), Attachment::Bytes(192 * 4 * 64));
        for reply in [
            None,
            Some(Redrawn {
                frame: None,
                areas: Vec::new(),
            }),
        ] {
            let reply = Reply::Scene(SceneReply::Redrawn(reply));
            assert_eq!(roundtrip_reply(reply.clone()), reply);
            assert_eq!(reply.expected_attachment(), Attachment::None);
        }
        for bad in [
            redrawn(Vec::new()),
            redrawn(vec![area(0, 128, 65)]),
            redrawn(vec![area(0, 0, 0)]),
            redrawn(vec![area(u32::MAX, 64, 0)]),
            redrawn(vec![area(0, 1, 0); MAX_REDRAWN_AREAS + 1]),
        ] {
            let env = Envelope {
                v: PROTOCOL_VERSION,
                session: [7u8; 16],
                generation: 1,
                request: 2,
                rev: 3,
                view: 4,
                body: bad,
            };
            let refused = env.encode().map(|bytes| Envelope::<Reply>::decode(&bytes));
            assert!(!matches!(refused, Ok(Ok(_))));
        }
    }

    #[test]
    fn a_page_is_asked_for_as_a_drag_would_leave_it_and_with_no_other_edit() {
        let target = SceneTarget::Node { page: 1, node: 7 };
        let port = |node, port| PortRef {
            page: 1,
            node,
            port,
        };
        let ask = |trial| {
            Request::Scene(SceneRequest::RenderPage {
                page: 1,
                x: -20,
                y: 40,
                w: 640,
                h: 480,
                scale: 3 << 15,
                font_epoch: 2,
                trial: Some(Box::new(trial)),
            })
        };
        for trial in [
            SceneTrial::Edit(SceneOp::Move {
                target,
                delta: SceneDelta::new(12.5, -3.0).unwrap(),
            }),
            SceneTrial::Edit(SceneOp::Resize {
                target,
                bounds: SceneRect::new(1.0, 2.0, 30.0, 40.0).unwrap(),
            }),
            SceneTrial::Edit(SceneOp::Rotate {
                target,
                angle: SceneAngle::new(45.0).unwrap(),
            }),
            SceneTrial::Edit(SceneOp::Connect {
                from: port(7, ScenePort::East),
                to: port(8, ScenePort::North),
                route: LineRoute::Curved,
                label: String::new(),
            }),
            SceneTrial::Edit(SceneOp::Connect {
                from: port(7, ScenePort::Floating),
                to: port(
                    8,
                    ScenePort::Near {
                        at: ScenePoint::new(-4.5, 80.25).unwrap(),
                        reach: 640,
                    },
                ),
                route: LineRoute::Straight,
                label: String::new(),
            }),
            SceneTrial::Line {
                from: port(7, ScenePort::South),
                to: ScenePoint::new(300.0, 10.25).unwrap(),
            },
        ] {
            let req = ask(trial);
            assert_eq!(roundtrip_request(req.clone()), req);
        }
        // Anything else that changes a document is not for trying out.
        for op in [SceneOp::Undo, SceneOp::DeleteTarget { target }] {
            let bytes = Envelope {
                v: PROTOCOL_VERSION,
                session: [1; 16],
                generation: 1,
                request: 1,
                rev: 0,
                view: 0,
                body: ask(SceneTrial::Edit(op)),
            }
            .encode()
            .unwrap();
            assert!(Envelope::<Request>::decode(&bytes).is_err());
        }
    }

    #[test]
    fn non_finite_and_out_of_bounds_scene_geometry_is_rejected() {
        assert_eq!(ScenePoint::new(f32::NAN, 0.0), Err(WebErrorCode::BadFrame));
        assert_eq!(
            ScenePoint::new(f32::INFINITY, 1.0),
            Err(WebErrorCode::BadFrame)
        );
        assert_eq!(
            SceneRect::new(0.0, 0.0, 0.0, 10.0),
            Err(WebErrorCode::BadFrame)
        );
        assert_eq!(
            SceneRect::new(0.0, 0.0, -5.0, 10.0),
            Err(WebErrorCode::BadFrame)
        );
        assert_eq!(
            SceneDelta::new(MAX_SCENE_COORD + 1.0, 0.0),
            Err(WebErrorCode::BadFrame)
        );
        assert_eq!(SceneAngle::new(f32::NAN), Err(WebErrorCode::BadFrame));
        assert!((SceneAngle::new(-90.0).unwrap().degrees() - 270.0).abs() < 1e-4);
    }

    #[test]
    fn audience_event_carries_only_frame_blank_or_end_and_rejects_tampering() {
        let frame = FrameMeta {
            lease: 1,
            x: 0,
            y: 0,
            w: 960,
            h: 540,
            stride: 960 * 4,
            partial: false,
            mode: PixelMode::Bitmap,
        };
        for ev in [
            AudienceEvent::Frame(frame),
            AudienceEvent::Blank,
            AudienceEvent::End,
        ] {
            let bytes = ev.encode();
            // Fixed tiny payload: no variable-length strings, notes, or document bytes exist.
            assert!(bytes.len() <= 27);
            assert_eq!(AudienceEvent::decode(&bytes), Ok(ev));
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert_eq!(
                AudienceEvent::decode(&trailing),
                Err(WebErrorCode::BadFrame)
            );
        }
        // Stride mismatch fails closed.
        let mut bad = AudienceEvent::Frame(frame).encode();
        bad[21] ^= 1;
        assert_eq!(AudienceEvent::decode(&bad), Err(WebErrorCode::BadFrame));
    }

    #[test]
    fn drawio_format_sniffing_routes_to_rosoom_and_rejects_scripts() {
        let good = b"<?xml version=\"1.0\"?><mxfile host=\"Rosoom\"></mxfile>";
        assert_eq!(
            detect_local_format(
                "ports.drawio",
                good,
                good.len() as u64,
                DEFAULT_SESSION_MEMORY_ALLOWANCE
            ),
            Ok((WebEngine::Rosoom, LocalFormat::Drawio))
        );
        let evil = b"<mxfile><script>alert(1)</script></mxfile>";
        assert_eq!(
            detect_local_format(
                "evil.drawio",
                evil,
                evil.len() as u64,
                DEFAULT_SESSION_MEMORY_ALLOWANCE
            ),
            Err(WebErrorCode::Unsupported)
        );
        let reply = Reply::Scene(SceneReply::Hit(Some(SceneTarget::Node {
            page: 0,
            node: 9,
        })));
        assert_eq!(roundtrip_reply(reply.clone()), reply);
    }

    #[test]
    fn fuzz_regression_rejects_noncanonical_scene_angles_and_negative_zero_floats() {
        // Exact crash input from fuzz-smoke (request_envelope): last 4 bytes encode
        // -5.2683e-25f32 (0x98232802), which previously rounded to 360.0f32 via rem_euclid.
        let crash: [u8; 70] = [
            0x01, 0x00, 0x95, 0x2b, 0x15, 0x15, 0x69, 0x0a, 0x6c, 0x69, 0x69, 0xff, 0xa3, 0x06,
            0x54, 0xb4, 0x15, 0x14, 0x69, 0x0a, 0x6c, 0x69, 0x69, 0x15, 0x15, 0x13, 0x00, 0xb4,
            0x15, 0x01, 0x00, 0x15, 0x15, 0x15, 0x05, 0x00, 0x00, 0x00, 0x3a, 0x3a, 0x3a, 0x3a,
            0x00, 0x00, 0x00, 0x00, 0x02, 0x0a, 0x02, 0xbf, 0x02, 0x28, 0x03, 0x02, 0xfe, 0x59,
            0x01, 0x00, 0x59, 0xff, 0x01, 0x00, 0x2f, 0xff, 0xff, 0xff, 0x02, 0x28, 0x23, 0x98,
        ];
        // Wire decode must reject non-canonical angles outright (and never break round-trip).
        if let Ok(env) = Envelope::<Request>::decode(&crash) {
            let encoded = env.encode().expect("re-encode");
            let again = Envelope::<Request>::decode(&encoded).expect("re-decode");
            assert_eq!(again, env);
            panic!("non-canonical negative wire angle must be rejected on decode");
        }

        // Constructor normalizes tiny negative angles strictly into [0.0, 360.0).
        let tiny_neg = f32::from_bits(0x9823_2802);
        let norm = SceneAngle::new(tiny_neg).unwrap();
        assert_eq!(norm.degrees(), 0.0);
        assert_eq!(norm.0, 0.0f32.to_bits());
        assert_eq!(SceneAngle::new(-0.0).unwrap().0, 0.0f32.to_bits());
        assert_eq!(SceneAngle::new(360.0).unwrap().0, 0.0f32.to_bits());
        assert_eq!(SceneAngle::new(-90.0).unwrap().degrees(), 270.0);

        // Wire decoder rejects -0.0, negative angles, >= 360.0, NaN, and infinity.
        for bad_bits in [
            (-0.0f32).to_bits(),
            (-1.0f32).to_bits(),
            0x9823_2802,
            360.0f32.to_bits(),
            720.0f32.to_bits(),
            f32::NAN.to_bits(),
            f32::INFINITY.to_bits(),
        ] {
            let raw = bad_bits.to_le_bytes();
            let mut r = Reader::new(&raw);
            assert_eq!(SceneAngle::read(&mut r), Err(WebErrorCode::BadFrame));
        }

        // Wire decoders for ScenePoint, SceneDelta, SceneRect reject -0.0 bits.
        let neg_zero_pair = [
            (-0.0f32).to_bits().to_le_bytes(),
            1.0f32.to_bits().to_le_bytes(),
        ]
        .concat();
        assert_eq!(
            ScenePoint::read(&mut Reader::new(&neg_zero_pair)),
            Err(WebErrorCode::BadFrame)
        );
        assert_eq!(
            SceneDelta::read(&mut Reader::new(&neg_zero_pair)),
            Err(WebErrorCode::BadFrame)
        );
        let neg_zero_rect = [
            (-0.0f32).to_bits().to_le_bytes(),
            0.0f32.to_bits().to_le_bytes(),
            10.0f32.to_bits().to_le_bytes(),
            10.0f32.to_bits().to_le_bytes(),
        ]
        .concat();
        assert_eq!(
            SceneRect::read(&mut Reader::new(&neg_zero_rect)),
            Err(WebErrorCode::BadFrame)
        );

        // Seeded mutation sweep over Request/Reply/AudienceEvent envelopes verifying
        // decode -> encode -> decode equality and bit-exact canonical encoding.
        let mut seed: u64 = 0x517c_c1b7_2722_0a95;
        let mut next_u8 = || -> u8 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 56) as u8
        };
        let mut buf = [0u8; 96];
        for len in [16usize, 32, 64, 70, 88] {
            for _ in 0..400 {
                for b in &mut buf[..len] {
                    *b = next_u8();
                }
                let slice = &buf[..len];
                if let Ok(env) = Envelope::<Request>::decode(slice) {
                    let encoded = env.encode().expect("re-encode request");
                    assert_eq!(encoded.as_slice(), slice);
                    assert_eq!(Envelope::<Request>::decode(&encoded).unwrap(), env);
                }
                if let Ok(env) = Envelope::<Reply>::decode(slice) {
                    let encoded = env.encode().expect("re-encode reply");
                    assert_eq!(encoded.as_slice(), slice);
                    assert_eq!(Envelope::<Reply>::decode(&encoded).unwrap(), env);
                }
                if let Ok(ev) = AudienceEvent::decode(slice) {
                    let encoded = ev.encode();
                    assert_eq!(encoded.as_slice(), slice);
                    assert_eq!(AudienceEvent::decode(&encoded).unwrap(), ev);
                }
            }
        }
    }
}
