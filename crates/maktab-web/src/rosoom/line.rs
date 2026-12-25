//! The handles of a selected connector: its ends, its bends and the middles between them.
//! What each of them does, and where, is as in the Rosoom app.

use super::RosoomEditorState;
use crate::locale::LocaleStrings;
use crate::scene::{hit_test_rotated_rect, snap_value, DragInput, Gesture, GestureKind};
use maktab_protocol::web::line::{
    LineEnd, LineEndPlace, LinePart, LineParts, LinkPoint, LinkShape, NEAR_PARTS,
};
use maktab_protocol::web::scene::{
    is_near_line, DiagramNodeSummary, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget,
};
use maktab_protocol::web::WebErrorCode;
use std::collections::VecDeque;

/// How near an end comes to a shape or to one of its points to go there, in CSS pixels.
const GRAB_PX: f32 = 10.0;
/// How near a bend settles on the line of its neighbours.
const SNAP_PX: f32 = 6.0;
/// Handles closer than this would cover each other.
const APART_PX: f32 = 14.0;
/// On top of a shape only the line itself is meant.
const ON_SHAPE_PX: f32 = 3.0;
/// Keys pressed before the document has the edit of an earlier one.
const MAX_WAITING_KEYS: usize = 32;

/// What a drag of a connector holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineHandle {
    End {
        start: bool,
    },
    Part(LinePart),
    /// The whole of a connector that is attached to nothing.
    Whole,
}

/// A handle as it is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineMark {
    pub handle: LineHandle,
    pub at: ScenePoint,
    pub look: &'static str,
    /// Another one is dragged, or it has no place of its own just now.
    pub away: bool,
}

/// The shape an end would go to, as it is marked.
#[derive(Clone, Debug, PartialEq)]
pub struct LineGoal {
    pub bounds: SceneRect,
    pub angle: f32,
    pub points: Vec<ScenePoint>,
    /// The point it would be fixed to. Without one it meets the shape anywhere.
    pub hot: Option<usize>,
}

/// What a key does to the handle that has the focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineKey {
    Move(f32, f32),
    /// Attach an end to the next shape, or the one before.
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

/// Handles of the selected connector.
#[derive(Clone, Debug, Default)]
pub(super) struct LineState {
    /// As the document told them last, and at which revision.
    parts: Option<(u32, LineParts)>,
    /// The handle that has the focus.
    focus: Option<LineHandle>,
    /// Where it was moved to: the document may name it anew.
    moved_to: Option<ScenePoint>,
    /// What was shown when a drag ended. It stays until the document tells the new places.
    landed: Option<Vec<LineMark>>,
    keys: VecDeque<LineKey>,
}

fn apart(a: ScenePoint, b: ScenePoint) -> f32 {
    (a.x() - b.x()).hypot(a.y() - b.y())
}

/// Parts in the order they have along the line.
fn along(part: LinePart) -> u32 {
    match part {
        LinePart::Leg(i) => i.saturating_mul(2),
        LinePart::Bend(i) => i.saturating_mul(2).saturating_add(1),
        LinePart::Segment { index, .. } => index,
    }
}

fn look_of(part: LinePart) -> &'static str {
    match part {
        LinePart::Leg(_) => "leg",
        LinePart::Bend(_) => "bend",
        LinePart::Segment { upright: false, .. } => "level",
        LinePart::Segment { upright: true, .. } => "upright",
    }
}

fn end_look(node: Option<u64>) -> &'static str {
    if node.is_some() {
        "attached"
    } else {
        "free"
    }
}

fn middle(rect: SceneRect) -> (f32, f32) {
    (rect.x() + rect.w() * 0.5, rect.y() + rect.h() * 0.5)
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

impl RosoomEditorState {
    /// The connector that has handles: its page and its number.
    pub fn line_target(&self) -> Option<(u32, u64)> {
        match self.selected.filter(|_| self.can_edit())? {
            SceneTarget::Edge { page, edge } if !self.has_several() => Some((page, edge)),
            _ => None,
        }
    }

    /// What is known about the selected connector.
    pub fn line(&self) -> Option<&LineParts> {
        let target = self.line_target()?;
        let (_, line) = self.line.parts.as_ref()?;
        (target == (line.page, line.edge)).then_some(line)
    }

    /// An edit is on its way, so the places are the ones before it.
    fn line_is_behind(&self) -> bool {
        let known = self.line.parts.as_ref().map(|(rev, _)| *rev);
        known.is_none_or(|rev| rev < self.expected_rev())
    }

    /// The revision of the places, once the document has every edit.
    pub fn line_rev(&self) -> Option<u32> {
        let (rev, _) = self
            .line
            .parts
            .as_ref()
            .filter(|_| !self.line_is_behind())?;
        Some(*rev)
    }

    pub(super) fn forget_line_focus(&mut self) {
        self.line = LineState {
            parts: self.line.parts.take(),
            ..LineState::default()
        };
    }

    /// The document tells about the selected connector. Returns the edit of a key that
    /// waited for it.
    pub fn on_line(&mut self, rev: u32, parts: Option<Box<LineParts>>) -> Option<SceneOp> {
        let Some(parts) = parts.map(|parts| *parts) else {
            self.line = LineState::default();
            self.drop_line_drag();
            return None;
        };
        let was = self.line.parts.replace((rev, parts));
        let (_, now) = self.line.parts.as_ref()?;
        // What was held may be another part by now.
        if was.is_some_and(|(_, was)| {
            was.path != now.path || was.spans != now.spans || was.ends != now.ends
        }) {
            self.drop_line_drag();
        }
        if self.line_is_behind() {
            return None;
        }
        self.line.landed = None;
        self.line.focus = self.focus_again();
        self.line.moved_to = None;
        while let Some(key) = self.line.keys.pop_front() {
            let op = self.line.focus.and_then(|on| self.line_key_op(on, key));
            if op.is_some() {
                return op;
            }
        }
        None
    }

    fn drop_line_drag(&mut self) {
        if (self.gesture).is_some_and(|g| matches!(g.kind, GestureKind::Line { .. })) {
            self.cancel_drag();
        }
    }

    /// The part that had the focus, wherever it is now in the line.
    fn focus_again(&self) -> Option<LineHandle> {
        let focus = self.line.focus?;
        let LineHandle::Part(part) = focus else {
            return Some(focus);
        };
        let line = self.line()?;
        let same = line.grips.iter().any(|(p, _)| *p == part);
        let Some(to) = self.line.moved_to else {
            return same.then_some(focus);
        };
        let alike = |other: &LinePart| match (part, other) {
            (LinePart::Segment { upright: a, .. }, LinePart::Segment { upright: b, .. }) => a == *b,
            (LinePart::Segment { .. }, _) => false,
            (_, other) => matches!(other, LinePart::Bend(_)),
        };
        let nearest = |wanted: &dyn Fn(&LinePart) -> bool| {
            line.grips
                .iter()
                .filter(|(p, _)| wanted(p))
                .min_by(|a, b| apart(a.1, to).total_cmp(&apart(b.1, to)))
                .map(|(p, _)| LineHandle::Part(*p))
        };
        nearest(&alike)
            .or_else(|| nearest(&|_| true))
            .or(Some(LineHandle::End { start: true }))
    }

    /// The handle the focus belongs on.
    pub fn line_focus(&self) -> Option<LineHandle> {
        self.line.focus
    }

    pub fn focus_line(&mut self, handle: LineHandle) {
        if self.line.focus != Some(handle) {
            self.line.focus = Some(handle);
            self.line.keys.clear();
        }
    }

    /// The handles of the selected connector in their order along it, as many as fit.
    pub fn line_marks(&self) -> Vec<LineMark> {
        if let Some(landed) = &self.line.landed {
            return landed.clone();
        }
        let Some(line) = self.line().filter(|_| !self.label.open) else {
            return Vec::new();
        };
        let zoom = self.transform.zoom;
        let mark = |handle, at, look| LineMark {
            handle,
            at,
            look,
            away: false,
        };
        let [start, end] = [(true, line.ends[0]), (false, line.ends[1])]
            .map(|(start, end)| mark(LineHandle::End { start }, end.at, end_look(end.node)));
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
            if matches!(part, LinePart::Bend(_))
                || self.line.focus == Some(handle)
                || taken
                    .iter()
                    .all(|other| apart(*other, at) * zoom >= APART_PX)
            {
                taken.push(at);
                parts.push((along(part), mark(handle, at, look_of(part))));
            }
        }
        parts.sort_by_key(|(place, _)| *place);
        let parts = parts.into_iter().map(|(_, mark)| mark);
        let mut marks: Vec<_> = [start].into_iter().chain(parts).chain([end]).collect();
        if let Some((held, input, at)) = self.line_drag() {
            let shown = self.held_mark(line, held, input, at);
            for mark in &mut marks {
                match shown {
                    Some((at, look)) if mark.handle == held => (mark.at, mark.look) = (at, look),
                    _ => mark.away = true,
                }
            }
        }
        marks
    }

    /// The drag of a connector that is going on: what it holds, the keys and the pointer.
    fn line_drag(&self) -> Option<(LineHandle, DragInput, ScenePoint)> {
        let gesture = self.gesture.filter(|g| g.started)?;
        match gesture.kind {
            GestureKind::Line { handle, input } => Some((handle, input, gesture.latest)),
            _ => None,
        }
    }

    /// Where the held handle is, once it has a place of its own.
    fn held_mark(
        &self,
        line: &LineParts,
        held: LineHandle,
        input: DragInput,
        at: ScenePoint,
    ) -> Option<(ScenePoint, &'static str)> {
        match held {
            LineHandle::Whole => None,
            LineHandle::Part(part) => {
                let (to, near) = self.bend_place(at, input);
                settled(line, part, to, near as f32 / NEAR_PARTS, input.shift)
                    .map(|at| (at, "bend"))
            }
            LineHandle::End { start } => match self.end_at(line, start, at, input)? {
                LineEnd::Free(at) => Some((at, "free")),
                LineEnd::On { node, at } => {
                    let shape = line.shapes.iter().find(|shape| shape.to == node)?;
                    let points = &shape.points;
                    let at = points.iter().find(|(point, _)| Some(*point) == at)?.1;
                    Some((at, "attached"))
                }
            },
        }
    }

    /// The handle nearest to `point` within `reach`.
    pub fn line_handle_near(&self, point: ScenePoint, reach: f32) -> Option<LineHandle> {
        self.line_marks()
            .into_iter()
            .filter(|mark| !mark.away)
            .map(|mark| (apart(mark.at, point), mark.handle))
            .filter(|(gap, _)| *gap <= reach)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, handle)| handle)
    }

    /// What a press on the line itself takes hold of, away from its handles.
    fn part_of_line_at(&self, point: ScenePoint, reach: f32) -> Option<LineHandle> {
        let line = self.line()?;
        let page = self.active_page_summary()?;
        let drawn = &page.edges.iter().find(|e| e.id == line.edge)?.points;
        let at = |p: ScenePoint| (p.x(), p.y());
        let near = |w: &[ScenePoint], reach| is_near_line(at(point), at(w[0]), at(w[1]), reach);
        if line.spans.is_empty() || !drawn.windows(2).any(|w| near(w, reach)) {
            return None;
        }
        if line.ends.iter().all(|end| end.node.is_none()) {
            return Some(LineHandle::Whole);
        }
        let from = |w: &[ScenePoint]| {
            let (a, b) = (at(w[0]), at(w[1]));
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let long = (dx * dx + dy * dy).max(1e-6);
            let t = (((point.x() - a.0) * dx + (point.y() - a.1) * dy) / long).clamp(0.0, 1.0);
            (point.x() - a.0 - dx * t).hypot(point.y() - a.1 - dy * t)
        };
        line.path
            .windows(2)
            .zip(&line.spans)
            .min_by(|a, b| from(a.0).total_cmp(&from(b.0)))
            .map(|(_, part)| LineHandle::Part(*part))
    }

    /// The selected connector is meant by a press here, although a shape is below it.
    pub(super) fn line_is_at(&self, point: ScenePoint) -> bool {
        let reach = ON_SHAPE_PX / self.transform.zoom;
        self.part_of_line_at(point, reach).is_some()
    }

    /// What a press on the selected connector takes hold of.
    pub(super) fn line_part_at(&self, point: ScenePoint) -> Option<LineHandle> {
        let reach = GRAB_PX / self.transform.zoom;
        self.line_handle_near(point, reach)
            // It is known already that the press was on the line.
            .or_else(|| self.part_of_line_at(point, 2.0 * reach))
    }

    pub fn begin_line(
        &mut self,
        handle: LineHandle,
        point: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        let (page, edge) = self.line_target().ok_or(WebErrorCode::Permission)?;
        // Words and colours on their way leave the line where it is.
        let known = self.line.parts.as_ref().map(|(rev, _)| *rev);
        if self.line().is_none() || !known.is_some_and(|rev| self.sent.keeps_lines(rev)) {
            return Err(WebErrorCode::Conflict);
        }
        self.chosen();
        self.line.landed = None;
        self.line.keys.clear();
        self.line.focus = (handle != LineHandle::Whole).then_some(handle);
        let target = SceneTarget::Edge { page, edge };
        let rev = self.expected_rev();
        self.gesture = Some(Gesture::begin_line(target, handle, point, rev, pointer_id));
        Ok(())
    }

    /// The drag is over: its handle stays where it was let go until the document answers.
    pub(super) fn line_let_go(&mut self) {
        let Some((held, input, at)) = self.line_drag() else {
            return;
        };
        self.line.focus = (held != LineHandle::Whole).then_some(held);
        self.line.moved_to = Some(self.bend_place(at, input).0);
        let marks = self.line_marks();
        self.line.landed = Some(marks);
    }

    /// Nothing came of the drag, or the edit was refused.
    pub(super) fn line_stays(&mut self) {
        self.line.landed = None;
        self.line.moved_to = None;
        self.line.keys.clear();
    }

    /// Where the pointer puts a bend, and how near its neighbours pull it.
    fn bend_place(&self, at: ScenePoint, input: DragInput) -> (ScenePoint, u32) {
        let grid = if input.alt { 0.0 } else { input.grid };
        let to = ScenePoint::new(snap_value(at.x(), grid), snap_value(at.y(), grid));
        let near = if input.alt {
            0.0
        } else {
            // A neighbour off the grid is at most half a step from it.
            (SNAP_PX / self.transform.zoom).max(grid * 0.5 + 0.02)
        };
        (to.unwrap_or(at), (near * NEAR_PARTS).ceil() as u32)
    }

    /// What a drag of a connector does when it ends as it is now.
    pub(super) fn line_op(
        &self,
        gesture: Gesture,
        handle: LineHandle,
        input: DragInput,
    ) -> Option<SceneOp> {
        let line = self.line().filter(|_| gesture.started)?;
        let target = gesture.target;
        match handle {
            LineHandle::Whole => {
                let grid = if input.alt { 0.0 } else { input.grid };
                let (dx, dy) = gesture.ghost_delta();
                let (mut dx, mut dy) = (snap_value(dx, grid), snap_value(dy, grid));
                if input.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                let delta = SceneDelta::new(dx, dy).ok()?;
                (dx != 0.0 || dy != 0.0).then_some(SceneOp::Move { target, delta })
            }
            LineHandle::Part(part) => {
                let (to, near) = self.bend_place(gesture.latest, input);
                Some(SceneOp::Bend {
                    target,
                    part,
                    to,
                    near,
                    level: input.shift,
                })
            }
            LineHandle::End { start } => {
                let to = self.end_at(line, start, gesture.latest, input)?;
                self.end_op(line, start, to)
            }
        }
    }

    fn end_op(&self, line: &LineParts, start: bool, to: LineEnd) -> Option<SceneOp> {
        let now = line.ends[usize::from(!start)];
        let same = match to {
            LineEnd::Free(at) => now.node.is_none() && apart(at, now.at) < 0.01,
            LineEnd::On { node, at } => {
                now.node == Some(node) && now.fixed == at.is_some() && at == fixed_at(line, now)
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

    /// The shape under `point`, or the front one with its border within `reach`.
    fn shape_at<'a>(
        &'a self,
        line: &'a LineParts,
        point: ScenePoint,
        reach: f32,
    ) -> Option<&'a LinkShape> {
        let page = self.active_page_summary()?;
        let hit = |node: &DiagramNodeSummary, room: f32| {
            let b = node.bounds;
            let (w, h) = (b.w() + 2.0 * room, b.h() + 2.0 * room);
            SceneRect::new(b.x() - room, b.y() - room, w, h)
                .is_ok_and(|b| hit_test_rotated_rect(point, b, node.angle.degrees()))
        };
        [0.0, reach].into_iter().find_map(|room| {
            page.nodes
                .iter()
                .rev()
                .filter(|node| hit(node, room))
                .find_map(|node| line.shapes.iter().find(|shape| shape.node == node.id))
        })
    }

    fn node(&self, id: u64) -> Option<&DiagramNodeSummary> {
        let page = self.active_page_summary()?;
        page.nodes.iter().find(|node| node.id == id)
    }

    /// The points of a shape that fit on the screen.
    fn points_shown<'a>(&self, shape: &'a LinkShape) -> &'a [(LinkPoint, ScenePoint)] {
        let size = self.node(shape.to).map_or(0.0, |node| {
            node.bounds.w().min(node.bounds.h()) * self.transform.zoom
        });
        let most = if size < 24.0 {
            0
        } else if size < 56.0 {
            4
        } else {
            shape.points.len()
        };
        &shape.points[..most.min(shape.points.len())]
    }

    /// With Shift, only level, upright and diagonal lines from the other end.
    fn lined_up(&self, line: &LineParts, start: bool, at: ScenePoint) -> ScenePoint {
        let other = line.ends[usize::from(start)];
        let from = other
            .node
            .filter(|_| !other.fixed)
            .and_then(|id| self.node(id))
            .map_or((other.at.x(), other.at.y()), |node| middle(node.bounds));
        let (dx, dy) = (at.x() - from.0, at.y() - from.1);
        let step = core::f32::consts::FRAC_PI_4;
        let (s, c) = ((dy.atan2(dx) / step).round() * step).sin_cos();
        let far = dx * c + dy * s;
        ScenePoint::new(from.0 + c * far, from.1 + s * far).unwrap_or(at)
    }

    /// Where an end let go here goes. Nowhere, on the shape at the other end.
    fn end_at(
        &self,
        line: &LineParts,
        start: bool,
        at: ScenePoint,
        input: DragInput,
    ) -> Option<LineEnd> {
        let at = if input.shift {
            self.lined_up(line, start, at)
        } else {
            at
        };
        let reach = GRAB_PX / self.transform.zoom;
        let Some(shape) = self.shape_at(line, at, reach) else {
            let grid = if input.alt { 0.0 } else { input.grid };
            let free = ScenePoint::new(snap_value(at.x(), grid), snap_value(at.y(), grid));
            return Some(LineEnd::Free(free.unwrap_or(at)));
        };
        if line.ends[usize::from(start)].node == Some(shape.to) {
            return None;
        }
        let point = self
            .points_shown(shape)
            .iter()
            .map(|(point, place)| (apart(*place, at), *point))
            .filter(|(gap, _)| *gap <= reach)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        Some(LineEnd::On {
            node: shape.to,
            at: point.map(|(_, point)| point),
        })
    }

    /// The shape an end is dragged to, to be marked.
    pub fn line_goal(&self) -> Option<LineGoal> {
        let line = self.line()?;
        let (LineHandle::End { start }, input, at) = self.line_drag()? else {
            return None;
        };
        let LineEnd::On { node, at } = self.end_at(line, start, at, input)? else {
            return None;
        };
        let shape = line.shapes.iter().find(|shape| shape.to == node)?;
        let points = self.points_shown(shape);
        let node = self.node(node)?;
        Some(LineGoal {
            bounds: node.bounds,
            angle: node.angle.degrees(),
            points: points.iter().map(|(_, at)| *at).collect(),
            hot: points.iter().position(|(point, _)| Some(*point) == at),
        })
    }

    /// The edit of a key on the handle that has the focus. While an earlier one is on its
    /// way the key waits: only then it is known where the handle is.
    pub fn line_key(&mut self, key: LineKey) -> Option<SceneOp> {
        let focus = self.line.focus.filter(|_| self.gesture.is_none())?;
        if self.line_is_behind() {
            let keys = &mut self.line.keys;
            if let (Some(LineKey::Move(dx, dy)), LineKey::Move(x, y)) = (keys.back_mut(), key) {
                *dx += x;
                *dy += y;
            } else if keys.len() < MAX_WAITING_KEYS {
                keys.push_back(key);
            }
            return None;
        }
        self.line_key_op(focus, key)
    }

    fn line_key_op(&mut self, focus: LineHandle, key: LineKey) -> Option<SceneOp> {
        let line = self.line()?;
        let target = SceneTarget::Edge {
            page: line.page,
            edge: line.edge,
        };
        match (focus, key) {
            (LineHandle::Part(part), LineKey::Remove) => {
                if matches!(part, LinePart::Leg(_)) {
                    return None;
                }
                let at = line.grips.iter().find(|(p, _)| *p == part)?.1;
                self.line.moved_to = Some(at);
                Some(SceneOp::RemoveBend { target, part })
            }
            (LineHandle::Part(part), LineKey::Move(dx, dy)) => {
                let at = line.grips.iter().find(|(p, _)| *p == part)?.1;
                let to = ScenePoint::new(at.x() + dx, at.y() + dy).ok()?;
                self.line.moved_to = Some(to);
                Some(SceneOp::Bend {
                    target,
                    part,
                    to,
                    near: 0,
                    level: false,
                })
            }
            // The arrows take an end off its shape, wherever it goes.
            (LineHandle::End { start }, LineKey::Move(dx, dy)) => {
                let at = line.ends[usize::from(!start)].at;
                let to = ScenePoint::new(at.x() + dx, at.y() + dy).ok()?;
                self.end_op(line, start, LineEnd::Free(to))
            }
            (LineHandle::End { start }, LineKey::Shape { back, rtl }) => {
                let [now, other] = [start, !start].map(|s| line.ends[usize::from(!s)].node);
                let mut shapes: Vec<_> = line
                    .shapes
                    .iter()
                    .map(|shape| shape.to)
                    .filter(|to| Some(*to) != other)
                    .filter_map(|to| Some((to, middle(self.node(to)?.bounds))))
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
                self.end_op(line, start, LineEnd::On { node, at: None })
            }
            (LineHandle::End { start }, LineKey::Point { back }) => {
                let end = line.ends[usize::from(!start)];
                let node = end.node?;
                let shape = line.shapes.iter().find(|shape| shape.to == node)?;
                // Anywhere on the shape comes before its first point.
                let points: Vec<_> = [None]
                    .into_iter()
                    .chain(shape.points.iter().map(|(point, _)| Some(*point)))
                    .collect();
                let now = fixed_at(line, end);
                let at = points.iter().position(|point| *point == now);
                let at = points[next_of(points.len(), at, back)?];
                self.end_op(line, start, LineEnd::On { node, at })
            }
            _ => None,
        }
    }

    /// The arrow keys on a selected connector move its free ends and its bends.
    pub fn nudge_line(&self, dx: f32, dy: f32) -> Option<SceneOp> {
        let line = self.line()?;
        let moves = line.ends.iter().any(|end| end.node.is_none())
            || (line.grips.iter()).any(|(part, _)| matches!(part, LinePart::Bend(_)))
            || line.path.len() > 2;
        let target = SceneTarget::Edge {
            page: line.page,
            edge: line.edge,
        };
        let delta = SceneDelta::new(dx, dy).ok()?;
        moves.then_some(SceneOp::Move { target, delta })
    }

    /// What a handle is, and what an end is attached to.
    pub fn line_name(&self, handle: LineHandle, s: &LocaleStrings) -> String {
        let number = |text: &str, i: u32| text.replace("{n}", &(i + 1).to_string());
        let start = match handle {
            LineHandle::Part(LinePart::Bend(i)) => return number(&s.line_bend, i),
            LineHandle::Part(LinePart::Leg(i)) => return number(&s.line_leg, i),
            LineHandle::Part(LinePart::Segment { index, upright }) => {
                let text = if upright {
                    &s.line_upright
                } else {
                    &s.line_level
                };
                return number(text, index);
            }
            LineHandle::Whole => return String::new(),
            LineHandle::End { start } => start,
        };
        let name = if start { &s.line_start } else { &s.line_end };
        let Some((line, end)) = self
            .line()
            .map(|line| (line, line.ends[usize::from(!start)]))
        else {
            return name.clone();
        };
        let Some(node) = end.node else {
            return s.line_free.replace("{end}", name);
        };
        let words = self.node(node).map(|node| node.label.split_whitespace());
        let words: Vec<_> = words.into_iter().flatten().collect();
        let shape = if words.is_empty() {
            s.line_unnamed.clone()
        } else {
            words.join(" ")
        };
        let points = line.shapes.iter().find(|shape| shape.to == node);
        let points = points.map_or(&[][..], |shape| &shape.points[..]);
        let at = fixed_at(line, end);
        let point = points.iter().position(|(point, _)| Some(*point) == at);
        let text = match point {
            Some(i) => s
                .line_at_point
                .replace("{n}", &(i + 1).to_string())
                .replace("{count}", &points.len().to_string()),
            None => s.line_attached.clone(),
        };
        // The words of the shape come last: they may have braces of their own.
        text.replace("{end}", name).replace("{shape}", &shape)
    }
}

/// The point of its shape an end is fixed to, when it is one of those that are offered.
fn fixed_at(line: &LineParts, end: LineEndPlace) -> Option<LinkPoint> {
    let node = end.node.filter(|_| end.fixed)?;
    let shape = line.shapes.iter().find(|shape| shape.to == node)?;
    shape
        .points
        .iter()
        .map(|(point, at)| (apart(*at, end.at), *point))
        .filter(|(gap, _)| *gap < 0.5)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, point)| point)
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
