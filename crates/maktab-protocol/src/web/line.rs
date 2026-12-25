//! The parts of a diagram connector that can be taken hold of: its two ends, its bends and
//! the middles between them. The page says what is held and moved; which handles there are,
//! and what comes of it, the document says.

use super::frame::{Reader, Writer};
use super::look::{read_option, write_option};
use super::scene::{canonical_f32_bits, PortRef, SceneAngle, SceneDelta, ScenePoint, SceneRect};
use super::WebErrorCode;
use alloc::vec::Vec;

/// The most corners and handles of one connector that are told.
pub const MAX_LINE_PLACES: usize = 512;
/// The most labels of one connector that are told.
pub const MAX_LINE_LABELS: usize = 64;
/// The most points of one shape that a connector can be fixed to.
pub const MAX_LINK_POINTS: usize = 16;
/// `near` of [`super::scene::SceneOp::Bend`] counts in these parts of a page unit.
pub const NEAR_PARTS: f32 = 64.0;
/// [`LineMove::pixel`] counts in these parts of a page unit.
pub const PIXEL_PARTS: f32 = 65_536.0;

/// How a new connector runs. The numbers on the wire are those of the yes or no that said
/// whether it has right angles, with one more for a curve.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LineRoute {
    Straight = 0,
    RightAngled = 1,
    Curved = 2,
}

impl LineRoute {
    /// As Rosoom itself draws a new connector: a curve, and around the shape when both of
    /// its ends are there.
    pub fn between(from: PortRef, to: PortRef) -> Self {
        if from.node == to.node {
            Self::RightAngled
        } else {
            Self::Curved
        }
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            0 => Ok(Self::Straight),
            1 => Ok(Self::RightAngled),
            2 => Ok(Self::Curved),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// A part of a connector between its ends.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LinePart {
    /// One of the bends.
    Bend(u32),
    /// The middle between two bends: moved, it becomes a bend.
    Leg(u32),
    /// A part of a right-angled line, which moves sideways as a whole.
    Segment { index: u32, upright: bool },
}

impl LinePart {
    pub(super) fn write(self, w: &mut Writer) {
        let (tag, index) = match self {
            Self::Bend(index) => (1, index),
            Self::Leg(index) => (2, index),
            Self::Segment { index, upright } => (3 + u8::from(upright), index),
        };
        w.u8(tag);
        w.u32(index);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let tag = r.u8()?;
        Self::read_as(tag, r)
    }

    fn read_as(tag: u8, r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let index = r.u32()?;
        match tag {
            1 => Ok(Self::Bend(index)),
            2 => Ok(Self::Leg(index)),
            3 | 4 => Ok(Self::Segment {
                index,
                upright: tag == 4,
            }),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// A point of a shape that a connector can be fixed to, in parts of its box.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LinkPoint(u32, u32);

impl LinkPoint {
    pub fn new(x: f32, y: f32) -> Result<Self, WebErrorCode> {
        // Neither holds for a value that is no number.
        if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
            Ok(Self(canonical_f32_bits(x), canonical_f32_bits(y)))
        } else {
            Err(WebErrorCode::BadFrame)
        }
    }

    pub fn x(self) -> f32 {
        f32::from_bits(self.0)
    }

    pub fn y(self) -> f32 {
        f32::from_bits(self.1)
    }

    fn write(self, w: &mut Writer) {
        w.u32(self.0);
        w.u32(self.1);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let read = Self(r.u32()?, r.u32()?);
        Self::new(read.x(), read.y()).and_then(|point| {
            // Minus zero is not written.
            (point == read)
                .then_some(read)
                .ok_or(WebErrorCode::BadFrame)
        })
    }
}

/// Where the end of a connector goes.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LineEnd {
    /// It stays at this place, attached to nothing.
    Free(ScenePoint),
    /// To a shape: to one of its points, or wherever the line meets it.
    On { node: u64, at: Option<LinkPoint> },
}

impl LineEnd {
    pub(super) fn write(self, w: &mut Writer) {
        match self {
            Self::Free(at) => {
                w.u8(1);
                at.write(w);
            }
            Self::On { node, at } => {
                w.u8(if at.is_some() { 3 } else { 2 });
                w.u64(node);
                if let Some(at) = at {
                    at.write(w);
                }
            }
        }
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            1 => Ok(Self::Free(ScenePoint::read(r)?)),
            tag @ (2 | 3) => Ok(Self::On {
                node: r.u64()?,
                at: match tag {
                    3 => Some(LinkPoint::read(r)?),
                    _ => None,
                },
            }),
            _ => Err(WebErrorCode::BadFrame),
        }
    }
}

/// A handle of a connector.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LineHandle {
    Start,
    End,
    Part(LinePart),
}

impl LineHandle {
    fn write(self, w: &mut Writer) {
        match self {
            Self::Start => w.u8(5),
            Self::End => w.u8(6),
            Self::Part(part) => part.write(w),
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        match r.u8()? {
            5 => Ok(Self::Start),
            6 => Ok(Self::End),
            tag => LinePart::read_as(tag, r).map(Self::Part),
        }
    }
}

/// What a finger, a pointer or the focus holds of a connector, as the page last knew it: a
/// handle and where it was, or whatever is at that place. By the time the document has the
/// edit, one before it may have moved it: the document finds it again.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LineHold {
    pub handle: Option<LineHandle>,
    pub at: ScenePoint,
    /// The revision the page has the place from. Edits up to it are known there.
    pub rev: u32,
}

impl LineHold {
    fn write(self, w: &mut Writer) {
        write_option(w, self.handle, |w, handle| handle.write(w));
        self.at.write(w);
        w.u32(self.rev);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            handle: read_option(r, LineHandle::read)?,
            at: ScenePoint::read(r)?,
            rev: r.u32()?,
        })
    }
}

/// What a pointer or a key does with what is held.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LineAct {
    Drag {
        to: ScenePoint,
        /// The step of the grid, in parts of a page unit: see [`NEAR_PARTS`].
        grid: u32,
        /// Only level, upright and, for an end, diagonal lines.
        level: bool,
        /// Neither the grid nor what is near pulls at it.
        loose: bool,
    },
    Move(SceneDelta),
    /// Attach an end to the next shape in reading order, or the one before.
    Shape {
        back: bool,
        rtl: bool,
    },
    /// Fix an end to the next point of its shape, or to none.
    Point {
        back: bool,
    },
    Remove,
}

/// A change to a connector as the page sees it. What comes of it the document finds out.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LineMove {
    pub page: u32,
    pub edge: u64,
    pub hold: LineHold,
    /// How large a CSS pixel is on the page, in parts of a page unit: see [`PIXEL_PARTS`].
    pub pixel: u32,
    pub act: LineAct,
}

impl LineMove {
    pub(super) fn write(&self, w: &mut Writer) {
        w.u32(self.page);
        w.u64(self.edge);
        self.hold.write(w);
        w.u32(self.pixel);
        match self.act {
            LineAct::Drag {
                to,
                grid,
                level,
                loose,
            } => {
                w.u8(1);
                to.write(w);
                w.u32(grid);
                w.bool(level);
                w.bool(loose);
            }
            LineAct::Move(delta) => {
                w.u8(2);
                delta.write(w);
            }
            LineAct::Shape { back, rtl } => {
                w.u8(3);
                w.bool(back);
                w.bool(rtl);
            }
            LineAct::Point { back } => {
                w.u8(4);
                w.bool(back);
            }
            LineAct::Remove => w.u8(5),
        }
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            page: r.u32()?,
            edge: r.u64()?,
            hold: LineHold::read(r)?,
            pixel: r.u32()?,
            act: match r.u8()? {
                1 => LineAct::Drag {
                    to: ScenePoint::read(r)?,
                    grid: r.u32()?,
                    level: r.bool()?,
                    loose: r.bool()?,
                },
                2 => LineAct::Move(SceneDelta::read(r)?),
                3 => LineAct::Shape {
                    back: r.bool()?,
                    rtl: r.bool()?,
                },
                4 => LineAct::Point { back: r.bool()? },
                5 => LineAct::Remove,
                _ => return Err(WebErrorCode::BadFrame),
            },
        })
    }
}

/// Which connector shows its handles, how large the page is shown, which handle has the
/// focus and what is dragged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineAsk {
    pub page: u32,
    pub edge: u64,
    pub pixel: u32,
    pub focus: Option<LineHold>,
    pub drag: Option<LineMove>,
}

impl LineAsk {
    pub(super) fn write(&self, w: &mut Writer) {
        w.u32(self.page);
        w.u64(self.edge);
        w.u32(self.pixel);
        write_option(w, self.focus, |w, focus| focus.write(w));
        write_option(w, self.drag, |w, drag| drag.write(w));
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            page: r.u32()?,
            edge: r.u64()?,
            pixel: r.u32()?,
            focus: read_option(r, LineHold::read)?,
            drag: read_option(r, LineMove::read)?,
        })
    }
}

/// How a handle looks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineLook {
    Free,
    Attached,
    Leg,
    Bend,
    Level,
    Upright,
}

impl LineLook {
    const ALL: [Self; 6] = [
        Self::Free,
        Self::Attached,
        Self::Leg,
        Self::Bend,
        Self::Level,
        Self::Upright,
    ];
}

/// A handle as it is shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineMark {
    pub handle: LineHandle,
    pub at: ScenePoint,
    pub look: LineLook,
    /// Another one is dragged, or it has no place of its own just now.
    pub away: bool,
    /// The shape an end is attached to in the document.
    pub node: Option<u64>,
    /// The point of that shape it is fixed to, counted from 1, and how many there are.
    pub point: [u8; 2],
}

/// The shape a dragged end would go to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineGoal {
    pub bounds: SceneRect,
    pub angle: SceneAngle,
    pub points: Vec<ScenePoint>,
    /// The point it would be fixed to. Without one it meets the shape anywhere.
    pub hot: Option<u8>,
}

/// What is shown of a selected connector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineView {
    pub page: u32,
    pub edge: u64,
    /// Its handles, in their order along it.
    pub marks: Vec<LineMark>,
    /// Which of them the focus is on.
    pub focus: Option<u32>,
    pub goal: Option<LineGoal>,
    /// Where its labels are. There only the label is held, not the line.
    pub labels: Vec<SceneRect>,
}

fn write_all<T>(w: &mut Writer, all: &[T], write: impl Fn(&mut Writer, &T)) {
    w.u32(all.len() as u32);
    for one in all {
        write(w, one);
    }
}

fn read_all<T>(
    r: &mut Reader<'_>,
    most: usize,
    read: impl Fn(&mut Reader<'_>) -> Result<T, WebErrorCode>,
) -> Result<Vec<T>, WebErrorCode> {
    let count = r.u32()? as usize;
    if count > most {
        return Err(WebErrorCode::Limit);
    }
    (0..count).map(|_| read(r)).collect()
}

impl LineView {
    pub(super) fn write(&self, w: &mut Writer) {
        w.u32(self.page);
        w.u64(self.edge);
        write_all(w, &self.marks, |w, mark| {
            mark.handle.write(w);
            mark.at.write(w);
            w.u8(mark.look as u8);
            w.bool(mark.away);
            write_option(w, mark.node, Writer::u64);
            for n in mark.point {
                w.u8(n);
            }
        });
        write_option(w, self.focus, Writer::u32);
        write_option(w, self.goal.as_ref(), |w, goal| {
            goal.bounds.write(w);
            goal.angle.write(w);
            write_all(w, &goal.points, |w, at| at.write(w));
            write_option(w, goal.hot, Writer::u8);
        });
        write_all(w, &self.labels, |w, label| label.write(w));
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        Ok(Self {
            page: r.u32()?,
            edge: r.u64()?,
            marks: read_all(r, MAX_LINE_PLACES + 2, |r| {
                Ok(LineMark {
                    handle: LineHandle::read(r)?,
                    at: ScenePoint::read(r)?,
                    look: *LineLook::ALL
                        .get(usize::from(r.u8()?))
                        .ok_or(WebErrorCode::BadFrame)?,
                    away: r.bool()?,
                    node: read_option(r, |r| r.u64())?,
                    point: [r.u8()?, r.u8()?],
                })
            })?,
            focus: read_option(r, |r| r.u32())?,
            goal: read_option(r, |r| {
                Ok(LineGoal {
                    bounds: SceneRect::read(r)?,
                    angle: SceneAngle::read(r)?,
                    points: read_all(r, MAX_LINK_POINTS, ScenePoint::read)?,
                    hot: read_option(r, |r| r.u8())?,
                })
            })?,
            labels: read_all(r, MAX_LINE_LABELS, SceneRect::read)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame::{
        Command, Envelope, Op, Reply, Request, MAX_HEADER_BYTES, PROTOCOL_VERSION,
    };
    use super::super::scene::{SceneOp, SceneReply, SceneRequest, SceneTarget, SceneTrial};
    use super::*;
    use alloc::boxed::Box;
    use alloc::vec;

    fn envelope<T>(body: T) -> Envelope<T> {
        Envelope {
            v: PROTOCOL_VERSION,
            session: [1; 16],
            generation: 1,
            request: 2,
            rev: 3,
            view: 0,
            body,
        }
    }

    fn at(x: f32, y: f32) -> ScenePoint {
        ScenePoint::new(x, y).unwrap()
    }

    const PARTS: [LinePart; 4] = [
        LinePart::Bend(0),
        LinePart::Leg(3),
        LinePart::Segment {
            index: 1,
            upright: false,
        },
        LinePart::Segment {
            index: 2,
            upright: true,
        },
    ];

    #[test]
    fn every_change_of_a_connector_arrives_and_can_be_tried() {
        let target = SceneTarget::Edge { page: 1, edge: 9 };
        let bends = PARTS.map(|part| SceneOp::Bend {
            target,
            part,
            to: at(12.5, -3.0),
            near: 384,
            level: true,
        });
        let corner = LinkPoint::new(0.25, 1.0).unwrap();
        let ends = [
            LineEnd::Free(at(7.0, 8.0)),
            LineEnd::On { node: 4, at: None },
            LineEnd::On {
                node: 4,
                at: Some(corner),
            },
        ]
        .map(|to| SceneOp::SetEnd {
            target,
            start: true,
            to,
        });
        let ask = |op| {
            envelope(Request::Scene(SceneRequest::RenderPage {
                page: 1,
                x: 0,
                y: 0,
                w: 64,
                h: 64,
                scale: 1 << 16,
                font_epoch: 1,
                trial: Some(Box::new(SceneTrial::Edit(op))),
            }))
        };
        let edit = |op| {
            envelope(Request::Apply(Op {
                id: [5; 16],
                command: Command::SceneOp(op),
            }))
        };
        for op in bends.into_iter().chain(ends) {
            for request in [edit(op.clone()), ask(op)] {
                let bytes = request.encode().unwrap();
                assert_eq!(Envelope::<Request>::decode(&bytes).unwrap(), request);
            }
        }
        let remove = SceneOp::RemoveBend {
            target,
            part: LinePart::Bend(1),
        };
        let request = edit(remove.clone());
        let bytes = request.encode().unwrap();
        assert_eq!(Envelope::<Request>::decode(&bytes).unwrap(), request);
        // Nothing is dragged to take a bend out.
        let bytes = ask(remove).encode().unwrap();
        assert!(Envelope::<Request>::decode(&bytes).is_err());
    }

    /// Every handle a connector can have, with every point of a shape, fits in one answer.
    #[test]
    fn the_largest_answer_about_a_connector_fits() {
        let mark = LineMark {
            handle: LineHandle::Part(PARTS[3]),
            at: at(3.0, 4.0),
            look: LineLook::Upright,
            away: true,
            node: Some(3),
            point: [16, 16],
        };
        let bounds = SceneRect::new(1.0, 2.0, 30.0, 12.0).unwrap();
        let view = LineView {
            page: 0,
            edge: 9,
            marks: vec![mark; MAX_LINE_PLACES + 2],
            focus: Some(7),
            goal: Some(LineGoal {
                bounds,
                angle: SceneAngle::new(30.0).unwrap(),
                points: vec![at(5.0, 6.0); MAX_LINK_POINTS],
                hot: Some(15),
            }),
            labels: vec![bounds; MAX_LINE_LABELS],
        };
        let small = LineView {
            marks: LineLook::ALL
                .map(|look| LineMark {
                    handle: LineHandle::Start,
                    look,
                    node: None,
                    ..mark
                })
                .to_vec(),
            focus: None,
            goal: None,
            labels: Vec::new(),
            ..view.clone()
        };
        for view in [None, Some(Box::new(view)), Some(Box::new(small))] {
            let reply = envelope(Reply::Scene(SceneReply::Line(view)));
            let bytes = reply.encode().unwrap();
            assert!(bytes.len() < MAX_HEADER_BYTES);
            assert_eq!(Envelope::<Reply>::decode(&bytes).unwrap(), reply);
        }
    }

    /// Everything a pointer and a key can do to every handle arrives, as an edit and in the
    /// question what is shown. Only what is dragged can be tried.
    #[test]
    fn what_is_held_and_done_arrives() {
        let handles = [
            None,
            Some(LineHandle::Start),
            Some(LineHandle::End),
            Some(LineHandle::Part(PARTS[2])),
        ];
        let drag = LineAct::Drag {
            to: at(12.5, -3.0),
            grid: 640,
            level: true,
            loose: false,
        };
        let acts = [
            drag,
            LineAct::Move(SceneDelta::new(1.0, -10.0).unwrap()),
            LineAct::Shape {
                back: false,
                rtl: true,
            },
            LineAct::Point { back: true },
            LineAct::Remove,
        ];
        for handle in handles {
            for act in acts {
                let hold = LineHold {
                    handle,
                    at: at(5.0, 6.0),
                    rev: 7,
                };
                let op = LineMove {
                    page: 1,
                    edge: 9,
                    hold,
                    pixel: 65_536,
                    act,
                };
                let ask = LineAsk {
                    page: 1,
                    edge: 9,
                    pixel: 32_768,
                    focus: handle.map(|_| hold),
                    drag: Some(op),
                };
                let edit = envelope(Request::Apply(Op {
                    id: [5; 16],
                    command: Command::SceneOp(SceneOp::Line(op)),
                }));
                let ask = envelope(Request::Scene(SceneRequest::Line(ask)));
                for request in [edit, ask] {
                    let bytes = request.encode().unwrap();
                    assert_eq!(Envelope::<Request>::decode(&bytes).unwrap(), request);
                }
                let tried = envelope(Request::Scene(SceneRequest::RenderPage {
                    page: 1,
                    x: 0,
                    y: 0,
                    w: 64,
                    h: 64,
                    scale: 1 << 16,
                    font_epoch: 1,
                    trial: Some(Box::new(SceneTrial::Edit(SceneOp::Line(op)))),
                }));
                let bytes = tried.encode().unwrap();
                let read = Envelope::<Request>::decode(&bytes);
                assert_eq!(read.is_ok(), act == drag, "{act:?}");
            }
        }
    }

    #[test]
    fn a_point_outside_its_shape_is_refused() {
        for (x, y) in [
            (-0.1, 0.5),
            (0.5, 1.5),
            (f32::NAN, 0.5),
            (0.5, f32::INFINITY),
        ] {
            assert_eq!(LinkPoint::new(x, y), Err(WebErrorCode::BadFrame));
        }
        assert_eq!(LinkPoint::new(-0.0, 1.0), LinkPoint::new(0.0, 1.0));
    }
}
