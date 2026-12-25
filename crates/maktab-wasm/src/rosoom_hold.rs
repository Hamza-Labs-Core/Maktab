//! The handles of a selected connector: which there are, what a press takes hold of, what a
//! drag and a key do with it, and what is shown meanwhile. What each of them does, and where,
//! is as in the Rosoom app. The page only says what is held and where it is moved.

use crate::rosoom_line::{over, LineEndPlace, LineParts, LinkShape, GRAB_PX};
use maktab_protocol::web::line::{
    LineAct, LineAsk, LineEnd, LineGoal, LineHandle, LineHold, LineLook, LineMark, LineMove,
    LinePart, LineView, LinkPoint, NEAR_PARTS, PIXEL_PARTS,
};
use maktab_protocol::web::scene::{
    is_near_line, SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget,
};
use rosoom_core::edit::{DiagramNode, DiagramSession};

/// How near a bend settles on the line of its neighbours, in CSS pixels.
const SNAP_PX: f32 = 6.0;
/// Handles closer than this would cover each other.
const APART_PX: f32 = 14.0;

/// What is held of a connector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Held {
    Handle(LineHandle),
    /// The whole of a connector that is attached to nothing.
    Whole,
}

/// More parts than this are not moved before the page has an answer.
const MOST_MOVED: usize = 64;

/// What the edits of one connector moved since anything else was edited. The page can be some
/// of them behind: what it still calls each part, and what that is now, if it is there.
#[derive(Debug, Default)]
pub struct Moved {
    line: (u32, u64),
    parts: Vec<MovedPart>,
}

#[derive(Debug)]
struct MovedPart {
    /// The revision that has it where it is now.
    rev: u32,
    was: LineHold,
    /// `None`: it was taken out.
    now: Option<LineHold>,
}

/// The same thing at the same place, whenever the page was told of it.
fn is_same(a: LineHold, b: LineHold) -> bool {
    (a.handle, a.at) == (b.handle, b.at)
}

/// How a drag goes on: where the pointer is and what pulls at it.
#[derive(Clone, Copy)]
struct Drag {
    to: ScenePoint,
    grid: f32,
    level: bool,
    loose: bool,
}

fn drag_of(act: &LineAct) -> Option<Drag> {
    let LineAct::Drag {
        to,
        grid,
        level,
        loose,
    } = *act
    else {
        return None;
    };
    Some(Drag {
        to,
        grid: if loose { 0.0 } else { grid as f32 / NEAR_PARTS },
        level,
        loose,
    })
}

fn snapped(v: f32, grid: f32) -> f32 {
    if grid > 0.0 {
        (v / grid).round() * grid
    } else {
        v
    }
}

impl Drag {
    fn on_grid(&self) -> ScenePoint {
        let at = |v| snapped(v, self.grid);
        ScenePoint::new(at(self.to.x()), at(self.to.y())).unwrap_or(self.to)
    }
}

fn apart(a: ScenePoint, b: ScenePoint) -> f32 {
    (a.x() - b.x()).hypot(a.y() - b.y())
}

fn nearest<T>(all: impl Iterator<Item = (f32, T)>, reach: f32) -> Option<T> {
    all.filter(|(gap, _)| *gap <= reach)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, one)| one)
}

/// Parts in the order they have along the line.
fn along(part: LinePart) -> u32 {
    match part {
        LinePart::Leg(i) => i.saturating_mul(2),
        LinePart::Bend(i) => i.saturating_mul(2).saturating_add(1),
        LinePart::Segment { index, .. } => index,
    }
}

fn look_of(part: LinePart) -> LineLook {
    match part {
        LinePart::Leg(_) => LineLook::Leg,
        LinePart::Bend(_) => LineLook::Bend,
        LinePart::Segment { upright: false, .. } => LineLook::Level,
        LinePart::Segment { upright: true, .. } => LineLook::Upright,
    }
}

/// Two parts of one kind, whatever their numbers are.
fn is_alike(part: LinePart, other: LinePart) -> bool {
    match (part, other) {
        (LinePart::Segment { upright: a, .. }, LinePart::Segment { upright: b, .. }) => a == b,
        _ => core::mem::discriminant(&part) == core::mem::discriminant(&other),
    }
}

/// A part that was moved is a bend then, or still a part of a right-angled line.
fn becomes(part: LinePart, other: LinePart) -> bool {
    match (part, other) {
        (LinePart::Segment { upright: a, .. }, LinePart::Segment { upright: b, .. }) => a == b,
        (LinePart::Segment { .. }, _) => false,
        (_, other) => matches!(other, LinePart::Bend(_)),
    }
}

/// Where a bend dragged to `to` settles, by the same rule as in the document: on the line
/// of its neighbours when it is near. `None` for a part that shows no bend, and for a bend
/// that goes away there.
fn settled(
    line: &LineParts,
    part: LinePart,
    to: ScenePoint,
    near: f32,
    level: bool,
) -> Option<ScenePoint> {
    let (before, after) = match part {
        LinePart::Bend(i) => (i as usize, i as usize + 2),
        LinePart::Leg(i) => (i as usize, i as usize + 1),
        LinePart::Segment { .. } => return None,
    };
    if line.spans.iter().all(|p| matches!(p, LinePart::Bend(_))) {
        // One part of it moves, and the rest follows.
        return Some(to);
    }
    let (before, after) = (line.path.get(before)?, line.path.get(after)?);
    let (mut x, mut y) = (to.x(), to.y());
    if level {
        if (x - before.x()).abs() < (y - before.y()).abs() {
            x = before.x();
        } else {
            y = before.y();
        }
        return ScenePoint::new(x, y).ok();
    }
    let (dx, dy) = (after.x() - before.x(), after.y() - before.y());
    let long = (dx * dx + dy * dy).max(0.01);
    let t = ((x - before.x()) * dx + (y - before.y()) * dy) / long;
    let off = (x - before.x() - dx * t).hypot(y - before.y() - dy * t);
    if !line.curved && (0.0..=1.0).contains(&t) && off <= near {
        return None;
    }
    let pull = |v: f32, places: [f32; 2]| {
        places
            .into_iter()
            .filter(|p| (p - v).abs() <= near)
            .min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()))
            .unwrap_or(v)
    };
    x = pull(x, [before.x(), after.x()]);
    y = pull(y, [before.y(), after.y()]);
    ScenePoint::new(x, y).ok()
}

/// The point of its shape an end is fixed to, when it is one of those that are offered.
fn fixed_at(line: &LineParts, end: LineEndPlace) -> Option<usize> {
    let shape = line.shape(end.node.filter(|_| end.fixed)?)?;
    let points = shape.points.iter().enumerate();
    nearest(points.map(|(i, (_, at))| (apart(*at, end.at), i)), 0.5)
}

/// The next place in a round of `len`, from `at` or from its beginning.
fn next_of(len: usize, at: Option<usize>, back: bool) -> Option<usize> {
    match (at, back) {
        _ if len == 0 => None,
        (None, false) => Some(0),
        (None, true) => Some(len - 1),
        (Some(at), false) => Some((at + 1) % len),
        (Some(at), true) => Some((at + len - 1) % len),
    }
}

/// One connector of `session`, on a page that is shown so large.
pub struct Hand<'a> {
    pub session: &'a DiagramSession,
    pub line: &'a LineParts,
    /// CSS pixels for one unit of the page.
    zoom: f32,
}

impl<'a> Hand<'a> {
    pub fn new(session: &'a DiagramSession, line: &'a LineParts, pixel: u32) -> Self {
        let zoom = PIXEL_PARTS / pixel.max(1) as f32;
        Self {
            session,
            line,
            zoom,
        }
    }

    fn reach(&self) -> f32 {
        GRAB_PX / self.zoom
    }

    fn node(&self, id: u64) -> Option<&'a DiagramNode> {
        let page = self.session.pages().get(self.line.page as usize)?;
        page.nodes.iter().find(|node| node.id == id)
    }

    fn middle(&self, id: u64) -> Option<(f32, f32)> {
        let b = self.node(id)?.bounds;
        Some((b.x + b.w * 0.5, b.y + b.h * 0.5))
    }

    /// Its handles in their order along it, as many as fit. The one in use always does.
    fn marks(&self, used: Option<LineHandle>) -> Vec<LineMark> {
        let line = self.line;
        let mark = |handle, at, look| LineMark {
            handle,
            at,
            look,
            away: false,
            node: None,
            point: [0, 0],
        };
        let [start, end] = [
            (LineHandle::Start, line.ends[0]),
            (LineHandle::End, line.ends[1]),
        ]
        .map(|(handle, end)| {
            let points = end.node.and_then(|node| line.shape(node));
            LineMark {
                node: end.node,
                point: [
                    fixed_at(line, end).map_or(0, |i| i as u8 + 1),
                    points.map_or(0, |shape| shape.points.len() as u8),
                ],
                ..mark(handle, end.at, end_look(end.node.is_some()))
            }
        });
        // A bend always shows. The rest give way to it and to the ends.
        let mut taken = vec![start.at, end.at];
        let (bends, rest): (Vec<_>, Vec<_>) = line
            .grips
            .iter()
            .copied()
            .partition(|(part, _)| matches!(part, LinePart::Bend(_)));
        let mut parts = Vec::new();
        for (part, at) in bends.into_iter().chain(rest) {
            let handle = LineHandle::Part(part);
            let has_room = || {
                let mut others = taken.iter();
                others.all(|other| apart(*other, at) * self.zoom >= APART_PX)
            };
            if matches!(part, LinePart::Bend(_)) || used == Some(handle) || has_room() {
                taken.push(at);
                parts.push((along(part), mark(handle, at, look_of(part))));
            }
        }
        parts.sort_by_key(|(place, _)| *place);
        let parts = parts.into_iter().map(|(_, mark)| mark);
        [start].into_iter().chain(parts).chain([end]).collect()
    }

    /// What lies at `point`: a handle, else a part of the line itself. Under a label there
    /// is only the label, which cannot be moved here.
    fn at(&self, point: ScenePoint) -> Option<Held> {
        let marks = self.marks(None).into_iter();
        let near = marks.map(|mark| (apart(mark.at, point), mark.handle));
        nearest(near, self.reach())
            .map(Held::Handle)
            // It is known already that the press was on the line.
            .or_else(|| self.part_at(point, 2.0 * self.reach()))
    }

    fn part_at(&self, point: ScenePoint, reach: f32) -> Option<Held> {
        let line = self.line;
        let at = |p: &ScenePoint| (p.x(), p.y());
        let is_on = |label: &SceneRect| {
            (label.x()..=label.x() + label.w()).contains(&point.x())
                && (label.y()..=label.y() + label.h()).contains(&point.y())
        };
        let near = |w: &[ScenePoint]| is_near_line(at(&point), at(&w[0]), at(&w[1]), reach);
        if line.spans.is_empty()
            || line.labels.iter().any(is_on)
            || !line.drawn.windows(2).any(near)
        {
            return None;
        }
        if line.ends.iter().all(|end| end.node.is_none()) {
            return Some(Held::Whole);
        }
        let from = |w: &[ScenePoint]| {
            let (a, b) = (at(&w[0]), at(&w[1]));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let long = (dx * dx + dy * dy).max(1e-6);
            let t = (((point.x() - a.0) * dx + (point.y() - a.1) * dy) / long).clamp(0.0, 1.0);
            (point.x() - a.0 - dx * t).hypot(point.y() - a.1 - dy * t)
        };
        let parts = line.path.windows(2).map(from).zip(&line.spans);
        nearest(parts, f32::INFINITY).map(|part| Held::Handle(LineHandle::Part(*part)))
    }

    /// What the page holds, wherever it is now. An end is an end wherever it is. A part that
    /// an edit moved meanwhile (`moved`) is the nearest one of the kind it became. Any other part
    /// that is not at its place got another number, or its place changed with a part beside it.
    pub fn find(&self, (hold, moved): (LineHold, bool)) -> Option<Held> {
        let part = match hold.handle {
            Some(LineHandle::Part(part)) => part,
            Some(end) => return Some(Held::Handle(end)),
            None => return self.at(hold.at),
        };
        let grips = &self.line.grips;
        let is_here = |at: ScenePoint| apart(at, hold.at) < 0.5;
        let same = |kind: &dyn Fn(LinePart, ScenePoint) -> bool| {
            let mut grips = grips.iter();
            grips.find(|(other, at)| kind(*other, *at)).map(|p| p.0)
        };
        let near = |wanted: &dyn Fn(LinePart) -> bool| {
            let grips = grips.iter().filter(|(other, _)| wanted(*other));
            nearest(
                grips.map(|(other, at)| (apart(*at, hold.at), *other)),
                f32::INFINITY,
            )
        };
        let by_name = || {
            same(&|other, at| is_alike(part, other) && is_here(at))
                .or_else(|| same(&|other, _| other == part))
        };
        let found = same(&|other, at| other == part && is_here(at))
            .or_else(|| if moved { None } else { by_name() })
            .or_else(|| near(&|other| becomes(part, other)))
            .or_else(|| near(&|_| true));
        found.map(|part| Held::Handle(LineHandle::Part(part)))
    }

    /// How near its neighbours pull a bend.
    fn pull(&self, drag: &Drag) -> u32 {
        let near = if drag.loose {
            0.0
        } else {
            // A neighbour off the grid is at most half a step from it.
            (SNAP_PX / self.zoom).max(drag.grid * 0.5 + 0.02)
        };
        (near * NEAR_PARTS).ceil() as u32
    }

    /// The edit that `act` is, and where it puts what is held.
    pub fn edit(&self, hold: LineHold, held: Held, act: &LineAct) -> Option<(SceneOp, LineHold)> {
        let line = self.line;
        let target = SceneTarget::Edge {
            page: line.page,
            edge: line.edge,
        };
        let grip = |part| {
            let mut grips = line.grips.iter();
            grips.find(|(other, _)| *other == part).map(|(_, at)| *at)
        };
        let on = |at| match held {
            Held::Handle(handle) => LineHold {
                handle: Some(handle),
                at,
                ..hold
            },
            Held::Whole => LineHold {
                handle: None,
                at,
                ..hold
            },
        };
        let bend = |part, to, near, level| {
            let op = SceneOp::Bend {
                target,
                part,
                to,
                near,
                level,
            };
            Some((op, on(to)))
        };
        let end = |start: bool, to| self.end_op(start, to).map(|op| (op, on(hold.at)));
        match (held, act) {
            (Held::Handle(LineHandle::Part(part)), LineAct::Remove) => {
                if matches!(part, LinePart::Leg(_)) {
                    return None;
                }
                Some((SceneOp::RemoveBend { target, part }, on(grip(part)?)))
            }
            (Held::Handle(LineHandle::Part(part)), LineAct::Move(by)) => {
                let at = grip(part)?;
                let to = ScenePoint::new(at.x() + by.dx(), at.y() + by.dy()).ok()?;
                bend(part, to, 0, false)
            }
            (Held::Handle(LineHandle::Part(part)), act) => {
                let drag = drag_of(act)?;
                bend(part, drag.on_grid(), self.pull(&drag), drag.level)
            }
            (Held::Handle(handle), act) => {
                let start = handle == LineHandle::Start;
                let now = line.ends[usize::from(!start)];
                let to = match *act {
                    LineAct::Drag { .. } => self.end_at(start, &drag_of(act)?)?,
                    // The arrows take an end off its shape, wherever it goes.
                    LineAct::Move(by) => LineEnd::Free(
                        ScenePoint::new(now.at.x() + by.dx(), now.at.y() + by.dy()).ok()?,
                    ),
                    LineAct::Shape { back, rtl } => self.next_shape(start, back, rtl)?,
                    LineAct::Point { back } => self.next_point(now, back)?,
                    LineAct::Remove => return None,
                };
                end(start, to)
            }
            (Held::Whole, act) => {
                let drag = drag_of(act)?;
                let by = |to: f32, from: f32| snapped(to - from, drag.grid);
                let mut dx = by(drag.to.x(), hold.at.x());
                let mut dy = by(drag.to.y(), hold.at.y());
                if drag.level {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                // The grid can take all of a small drag away.
                if dx == 0.0 && dy == 0.0 {
                    return None;
                }
                let delta = SceneDelta::new(dx, dy).ok()?;
                Some((SceneOp::Move { target, delta }, on(drag.to)))
            }
        }
    }

    fn end_op(&self, start: bool, to: LineEnd) -> Option<SceneOp> {
        let line = self.line;
        let now = line.ends[usize::from(!start)];
        let same = match to {
            LineEnd::Free(at) => now.node.is_none() && apart(at, now.at) < 0.01,
            LineEnd::On { node, at } => {
                now.node == Some(node) && now.fixed == at.is_some() && at == self.fixed(now)
            }
        };
        (!same).then_some(SceneOp::SetEnd {
            target: SceneTarget::Edge {
                page: line.page,
                edge: line.edge,
            },
            start,
            to,
        })
    }

    fn fixed(&self, end: LineEndPlace) -> Option<LinkPoint> {
        let shape = self.line.shape(end.node?)?;
        fixed_at(self.line, end).map(|i| shape.points[i].0)
    }

    fn next_shape(&self, start: bool, back: bool, rtl: bool) -> Option<LineEnd> {
        let line = self.line;
        let [now, other] = [start, !start].map(|s| line.ends[usize::from(!s)].node);
        let mut shapes: Vec<_> = line
            .shapes
            .iter()
            .map(|shape| shape.to)
            .filter(|to| Some(*to) != other)
            .filter_map(|to| Some((to, self.middle(to)?)))
            .collect();
        // In reading order.
        shapes.sort_by(|(a, (ax, ay)), (b, (bx, by))| {
            let side = if rtl {
                bx.total_cmp(ax)
            } else {
                ax.total_cmp(bx)
            };
            ay.total_cmp(by).then(side).then(a.cmp(b))
        });
        shapes.dedup_by_key(|(to, _)| *to);
        let at = shapes.iter().position(|(to, _)| Some(*to) == now);
        let (node, _) = shapes[next_of(shapes.len(), at, back)?];
        Some(LineEnd::On { node, at: None })
    }

    fn next_point(&self, end: LineEndPlace, back: bool) -> Option<LineEnd> {
        let node = end.node?;
        let points = &self.line.shape(node)?.points;
        // Anywhere on the shape comes before its first point.
        let now = fixed_at(self.line, end).map_or(0, |i| i + 1);
        let next = next_of(points.len() + 1, Some(now), back)?;
        let at = next.checked_sub(1).map(|i| points[i].0);
        Some(LineEnd::On { node, at })
    }

    /// The points of a shape that fit on the screen.
    fn points_shown(&self, shape: &'a LinkShape) -> &'a [(LinkPoint, ScenePoint)] {
        let size = self
            .node(shape.to)
            .map_or(0.0, |node| node.bounds.w.min(node.bounds.h) * self.zoom);
        let most = if size < 24.0 {
            0
        } else if size < 56.0 {
            4
        } else {
            shape.points.len()
        };
        &shape.points[..most.min(shape.points.len())]
    }

    /// Only level, upright and diagonal lines from the other end.
    fn lined_up(&self, start: bool, at: ScenePoint) -> ScenePoint {
        let other = self.line.ends[usize::from(start)];
        let from = other
            .node
            .filter(|_| !other.fixed)
            .and_then(|id| self.middle(id))
            .unwrap_or((other.at.x(), other.at.y()));
        let (dx, dy) = (at.x() - from.0, at.y() - from.1);
        let step = core::f32::consts::FRAC_PI_4;
        let (s, c) = ((dy.atan2(dx) / step).round() * step).sin_cos();
        let far = dx * c + dy * s;
        ScenePoint::new(from.0 + c * far, from.1 + s * far).unwrap_or(at)
    }

    /// Where an end let go here goes. Nowhere, on the shape at the other end.
    fn end_at(&self, start: bool, drag: &Drag) -> Option<LineEnd> {
        let line = self.line;
        let to = if drag.level {
            self.lined_up(start, drag.to)
        } else {
            drag.to
        };
        let reach = self.reach();
        let is_open = |node: &DiagramNode| line.shapes.iter().any(|shape| shape.node == node.id);
        let under = over(
            self.session,
            line.page as usize,
            (to.x(), to.y()),
            reach,
            is_open,
        );
        // What is locked is no place for it, and neither is what is below that.
        let shape = under.and_then(|node| line.shapes.iter().find(|shape| shape.node == node.id));
        let Some(shape) = shape else {
            return Some(LineEnd::Free(Drag { to, ..*drag }.on_grid()));
        };
        if line.ends[usize::from(start)].node == Some(shape.to) {
            return None;
        }
        let points = self.points_shown(shape).iter();
        let at = nearest(points.map(|(point, at)| (apart(*at, to), *point)), reach);
        Some(LineEnd::On { node: shape.to, at })
    }

    /// Where the held handle is, once it has a place of its own.
    fn held_mark(&self, held: LineHandle, drag: &Drag) -> Option<(ScenePoint, LineLook)> {
        let start = match held {
            LineHandle::Part(part) => {
                let near = self.pull(drag) as f32 / NEAR_PARTS;
                return settled(self.line, part, drag.on_grid(), near, drag.level)
                    .map(|at| (at, LineLook::Bend));
            }
            end => end == LineHandle::Start,
        };
        match self.end_at(start, drag)? {
            LineEnd::Free(at) => Some((at, end_look(false))),
            LineEnd::On { node, at } => {
                let points = &self.line.shape(node)?.points;
                let at = points.iter().find(|(point, _)| Some(*point) == at)?.1;
                Some((at, end_look(true)))
            }
        }
    }

    /// The shape an end is dragged to, to be marked.
    fn goal(&self, held: LineHandle, drag: &Drag) -> Option<LineGoal> {
        if matches!(held, LineHandle::Part(_)) {
            return None;
        }
        let LineEnd::On { node, at } = self.end_at(held == LineHandle::Start, drag)? else {
            return None;
        };
        let points = self.points_shown(self.line.shape(node)?);
        let node = self.node(node)?;
        let b = node.bounds;
        Some(LineGoal {
            bounds: SceneRect::new(b.x, b.y, b.w, b.h).ok()?,
            angle: SceneAngle::new(node.rotation_deg).ok()?,
            points: points.iter().map(|(_, at)| *at).collect(),
            hot: points
                .iter()
                .position(|(point, _)| Some(*point) == at)
                .map(|i| i as u8),
        })
    }

    /// What is shown of it.
    pub fn view(&self, ask: &LineAsk, moved: &Moved) -> LineView {
        let line = self.line;
        let drag = ask.drag.and_then(|op| Some((op, drag_of(&op.act)?)));
        let held = drag.and_then(|(op, drag)| Some((self.find(moved.held_by(line, &op)?)?, drag)));
        let used = match held {
            Some((held, _)) => Some(held),
            None => ask.focus.and_then(|focus| {
                let start = Held::Handle(LineHandle::Start);
                let gone = focus.handle.map(|_| start);
                let now = moved.now(line, focus);
                now.and_then(|now| self.find(now)).or(gone)
            }),
        };
        let used = used.and_then(|held| match held {
            Held::Handle(handle) => Some(handle),
            Held::Whole => None,
        });
        let mut marks = self.marks(used);
        let mut goal = None;
        if let Some((held, drag)) = held {
            let shown = used.and_then(|handle| self.held_mark(handle, &drag));
            for mark in &mut marks {
                match shown {
                    Some((at, look)) if Some(mark.handle) == used => {
                        (mark.at, mark.look) = (at, look);
                    }
                    _ => mark.away = true,
                }
            }
            if let Held::Handle(handle) = held {
                goal = self.goal(handle, &drag);
            }
        }
        LineView {
            page: line.page,
            edge: line.edge,
            focus: used
                .and_then(|used| marks.iter().position(|mark| mark.handle == used))
                .map(|i| i as u32),
            marks,
            goal,
            labels: line.labels.clone(),
        }
    }
}

fn end_look(is_attached: bool) -> LineLook {
    if is_attached {
        LineLook::Attached
    } else {
        LineLook::Free
    }
}

impl Moved {
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// `op` made revision `rev`, and what it held is `now`. `None`: it is gone.
    pub fn add(&mut self, rev: u32, op: &LineMove, now: Option<LineHold>) {
        if self.line != (op.page, op.edge) {
            self.forget();
            self.line = (op.page, op.edge);
        }
        self.parts.retain(|part| !is_same(part.was, op.hold));
        if self.parts.len() == MOST_MOVED {
            self.parts.remove(0);
        }
        self.parts.push(MovedPart {
            rev,
            was: op.hold,
            now,
        });
    }

    /// `hold` as it is called now, and whether an edit has moved it since the page was told.
    /// The page can have it at a place on the way, where it was shown while it was dragged.
    /// What the page knew when it took hold of it is not new. `None`: it was taken out.
    fn now(&self, line: &LineParts, hold: LineHold) -> Option<(LineHold, bool)> {
        // What is there under its name and at its place is what a page means that knows the
        // line as it is, whatever had that name and place before.
        let is_there = |(part, at): &(LinePart, ScenePoint)| {
            hold.handle == Some(LineHandle::Part(*part)) && apart(*at, hold.at) < 0.01
        };
        if self.line != (line.page, line.edge) || line.grips.iter().any(is_there) {
            return Some((hold, false));
        }
        let known = hold.rev;
        let newer = || self.parts.iter().filter(move |part| part.rev > known);
        if let Some(part) = newer().find(|part| is_same(part.was, hold)) {
            return part.now.map(|now| (now, true));
        }
        let last = newer().next_back();
        let is_moved =
            last.is_some_and(|part| part.was.handle == hold.handle && part.now.is_some());
        Some((hold, is_moved))
    }

    /// What `op` holds. A pointer that comes down again takes what is there now, a key goes
    /// on with what the keys before it moved.
    pub fn held_by(&self, line: &LineParts, op: &LineMove) -> Option<(LineHold, bool)> {
        match op.act {
            LineAct::Drag { .. } if op.hold.handle.is_none() => Some((op.hold, false)),
            _ => self.now(line, op.hold),
        }
    }
}
