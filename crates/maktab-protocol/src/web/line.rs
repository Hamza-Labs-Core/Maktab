//! The parts of a diagram connector that can be taken hold of: its two ends, its bends and
//! the middles between them, with the shapes an end can go to.

use super::frame::{Reader, Writer};
use super::scene::{canonical_f32_bits, PortRef, ScenePoint, MAX_SUMMARY_NODES};
use super::WebErrorCode;
use alloc::vec::Vec;

/// The most corners and handles of one connector that are told.
pub const MAX_LINE_PLACES: usize = 512;
/// The most points of one shape that a connector can be fixed to.
pub const MAX_LINK_POINTS: usize = 16;
/// `near` of [`super::scene::SceneOp::Bend`] counts in these parts of a page unit.
pub const NEAR_PARTS: f32 = 64.0;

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

/// An end of a connector as it is drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineEndPlace {
    pub at: ScenePoint,
    /// The shape it is attached to.
    pub node: Option<u64>,
    /// It is fixed to a point of that shape.
    pub fixed: bool,
}

/// A shape that the end of a connector can go to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkShape {
    /// The shape under the pointer.
    pub node: u64,
    /// The one that is attached then: the row, for a cell of a table.
    pub to: u64,
    /// Its points, and where they are on the page. The most important ones come first.
    pub points: Vec<(LinkPoint, ScenePoint)>,
}

/// What can be taken hold of on one connector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineParts {
    pub page: u32,
    pub edge: u64,
    /// The start and the end.
    pub ends: [LineEndPlace; 2],
    /// Its corners, with both ends. A curve runs between them.
    pub path: Vec<ScenePoint>,
    /// What is moved by dragging the line between two corners. Empty when it cannot be bent.
    pub spans: Vec<LinePart>,
    /// The parts that have a handle, and where.
    pub grips: Vec<(LinePart, ScenePoint)>,
    pub curved: bool,
    /// The shapes an end can go to, from the back to the front.
    pub shapes: Vec<LinkShape>,
}

fn count(r: &mut Reader<'_>, most: usize) -> Result<usize, WebErrorCode> {
    let count = r.u32()? as usize;
    if count > most {
        return Err(WebErrorCode::Limit);
    }
    Ok(count)
}

impl LineParts {
    pub(super) fn write(&self, w: &mut Writer) {
        w.u32(self.page);
        w.u64(self.edge);
        for end in &self.ends {
            end.at.write(w);
            super::look::write_option(w, end.node, |w, node| w.u64(node));
            w.bool(end.fixed);
        }
        w.u32(self.path.len() as u32);
        for at in &self.path {
            at.write(w);
        }
        w.u32(self.spans.len() as u32);
        for part in &self.spans {
            part.write(w);
        }
        w.u32(self.grips.len() as u32);
        for (part, at) in &self.grips {
            part.write(w);
            at.write(w);
        }
        w.bool(self.curved);
        w.u32(self.shapes.len() as u32);
        for shape in &self.shapes {
            w.u64(shape.node);
            w.u64(shape.to);
            w.u32(shape.points.len() as u32);
            for (point, at) in &shape.points {
                point.write(w);
                at.write(w);
            }
        }
    }

    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, WebErrorCode> {
        let page = r.u32()?;
        let edge = r.u64()?;
        let mut end = || -> Result<LineEndPlace, WebErrorCode> {
            Ok(LineEndPlace {
                at: ScenePoint::read(r)?,
                node: super::look::read_option(r, |r| r.u64())?,
                fixed: r.bool()?,
            })
        };
        let ends = [end()?, end()?];
        let mut path = Vec::new();
        for _ in 0..count(r, MAX_LINE_PLACES)? {
            path.push(ScenePoint::read(r)?);
        }
        let mut spans = Vec::new();
        for _ in 0..count(r, MAX_LINE_PLACES)? {
            spans.push(LinePart::read(r)?);
        }
        let mut grips = Vec::new();
        for _ in 0..count(r, MAX_LINE_PLACES)? {
            grips.push((LinePart::read(r)?, ScenePoint::read(r)?));
        }
        let curved = r.bool()?;
        let mut shapes = Vec::new();
        for _ in 0..count(r, MAX_SUMMARY_NODES)? {
            let node = r.u64()?;
            let to = r.u64()?;
            let mut points = Vec::new();
            for _ in 0..count(r, MAX_LINK_POINTS)? {
                points.push((LinkPoint::read(r)?, ScenePoint::read(r)?));
            }
            shapes.push(LinkShape { node, to, points });
        }
        Ok(Self {
            page,
            edge,
            ends,
            path,
            spans,
            grips,
            curved,
            shapes,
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

    /// As many shapes as a page tells of, each with every point, fit in one answer.
    #[test]
    fn the_largest_answer_about_a_connector_fits() {
        let end = LineEndPlace {
            at: at(1.0, 2.0),
            node: Some(3),
            fixed: true,
        };
        let point = (LinkPoint::new(0.5, 0.0).unwrap(), at(3.0, 4.0));
        let parts = LineParts {
            page: 0,
            edge: 9,
            ends: [end, LineEndPlace { node: None, ..end }],
            path: vec![at(1.0, 2.0); MAX_LINE_PLACES],
            spans: vec![PARTS[2]; MAX_LINE_PLACES],
            grips: vec![(PARTS[0], at(5.0, 6.0)); MAX_LINE_PLACES],
            curved: true,
            shapes: vec![
                LinkShape {
                    node: 1,
                    to: 2,
                    points: vec![point; MAX_LINK_POINTS],
                };
                MAX_SUMMARY_NODES
            ],
        };
        for parts in [None, Some(Box::new(parts))] {
            let reply = envelope(Reply::Scene(SceneReply::LineParts(parts)));
            let bytes = reply.encode().unwrap();
            assert!(bytes.len() < MAX_HEADER_BYTES);
            assert_eq!(Envelope::<Reply>::decode(&bytes).unwrap(), reply);
        }
        let ask = envelope(Request::Scene(SceneRequest::LineParts { page: 2, edge: 9 }));
        let bytes = ask.encode().unwrap();
        assert_eq!(Envelope::<Request>::decode(&bytes).unwrap(), ask);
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
