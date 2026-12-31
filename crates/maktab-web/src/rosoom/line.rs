//! The selected connector on the page: what is held of it, and what its worker says there is
//! to hold. The worker finds out what a drag or a key does, so nothing here waits for it: an
//! edit made before the last one is answered is about what is there by then.

use super::RosoomEditorState;
use crate::locale::LocaleStrings;
use crate::scene::{arrow_delta, hit_test_rotated_rect, DragInput, Gesture, GestureKind};
use crate::small::distance;
use maktab_protocol::web::line::{
    LineAct, LineAsk, LineHandle, LineHold, LineLook, LineMark, LineMove, LinePart, LineView,
    NEAR_PARTS, PIXEL_PARTS,
};
use maktab_protocol::web::scene::{is_near_line, SceneDelta, SceneOp, ScenePoint, SceneTarget};
use maktab_protocol::web::WebErrorCode;

/// How near an end comes to a shape or to one of its points to go there, in CSS pixels.
const GRAB_PX: f32 = 10.0;
/// On top of a shape only the line itself is meant.
const ON_SHAPE_PX: f32 = 3.0;

/// The handles of the selected connector.
#[derive(Clone, Debug, Default)]
pub(super) struct LineState {
    /// As the document told them last, and at which revision.
    view: Option<(u32, Box<LineView>)>,
    /// What has the focus.
    focus: Option<LineHold>,
}

impl RosoomEditorState {
    /// The connector that has handles: its page and its number.
    pub fn line_target(&self) -> Option<(u32, u64)> {
        match self.selected.filter(|_| self.can_edit())? {
            SceneTarget::Edge { page, edge } if !self.has_several() => Some((page, edge)),
            _ => None,
        }
    }

    /// What is known about the selected connector. While something is on its way that is what
    /// was shown last, so nothing jumps back.
    pub fn line(&self) -> Option<&LineView> {
        let target = self.line_target()?;
        let (_, view) = self.line.view.as_ref()?;
        (target == (view.page, view.edge)).then_some(view)
    }

    /// The revision of the places, once the document has every edit.
    pub fn line_rev(&self) -> Option<u32> {
        let (rev, _) = self.line.view.as_ref()?;
        (*rev >= self.expected_rev()).then_some(*rev)
    }

    /// What the worker is asked to tell about it.
    pub fn line_ask(&self) -> Option<LineAsk> {
        let (page, edge) = self.line_target()?;
        Some(LineAsk {
            page,
            edge,
            pixel: self.pixel(),
            focus: self.line.focus,
            drag: self.gesture.and_then(|gesture| self.line_drag(gesture)),
        })
    }

    /// The document tells about a connector. `is_last`: nothing else was asked since. It says
    /// where the focus is now, but it gives none: after a deletion the question that was asked
    /// before it is still answered.
    pub fn on_line(&mut self, rev: u32, view: Option<Box<LineView>>, is_last: bool) {
        self.line.view = view.map(|view| (rev, view));
        if is_last
            && self.line.focus.is_some()
            && self.line_rev().is_some()
            && self.gesture.is_none()
        {
            let focus = self.line().and_then(|view| {
                let mark = view.marks.get(view.focus? as usize)?;
                Some(hold_of(mark, rev))
            });
            self.line.focus = focus;
        }
    }

    /// The handles of the selected connector in their order along it.
    pub fn line_marks(&self) -> &[LineMark] {
        let line = self.line().filter(|_| !self.label.open);
        line.map_or(&[], |line| &line.marks[..])
    }

    /// The handle that has the focus: its place among them.
    pub fn line_focus(&self) -> Option<usize> {
        let focus = self.line.focus?.handle;
        let mut marks = self.line_marks().iter();
        marks.position(|mark| Some(mark.handle) == focus)
    }

    /// Something of the line has the focus, although its handle may not be known yet.
    pub fn holds_line_focus(&self) -> bool {
        self.line.focus.is_some()
    }

    /// After a deletion nothing of the line has the focus, as in the app.
    pub(super) fn line_sent(&mut self, op: &SceneOp) {
        if matches!(op, SceneOp::Line(line) if line.act == LineAct::Remove) {
            self.line.focus = None;
        }
    }

    /// How far an arrow key moves something: a step of the grid, or five with Shift.
    pub fn arrow_delta(&self, key: &str, shift: bool) -> Option<(f32, f32)> {
        arrow_delta(key, self.snap_grid * if shift { 5.0 } else { 1.0 })
    }

    pub fn focus_line(&mut self, index: usize) {
        if self.line_focus() != Some(index) {
            self.line.focus = self.hold_at(index);
        }
    }

    /// The revision of what is shown of the line, also when the document is ahead of it.
    fn shown_rev(&self) -> u32 {
        self.line.view.as_ref().map_or(0, |(rev, _)| *rev)
    }

    fn hold_at(&self, index: usize) -> Option<LineHold> {
        let mark = self.line_marks().get(index)?;
        Some(hold_of(mark, self.shown_rev()))
    }

    pub(super) fn forget_line(&mut self) {
        self.line = LineState::default();
    }

    fn pixel(&self) -> u32 {
        (PIXEL_PARTS / self.transform.zoom).round() as u32
    }

    /// How near the pointer must come to something, in the parts the document counts in.
    pub(super) fn grab(&self) -> u32 {
        (GRAB_PX / self.transform.zoom * NEAR_PARTS).ceil() as u32
    }

    /// The handle nearest to `point` within `reach`: its place among them.
    pub fn line_handle_near(&self, point: ScenePoint, reach: f32) -> Option<usize> {
        let gap = |mark: &LineMark| {
            let (x, y) = (mark.at.x() - point.x(), mark.at.y() - point.y());
            distance(x.into(), y.into())
        };
        self.line_marks()
            .iter()
            .enumerate()
            .filter(|(_, mark)| !mark.away && gap(mark) <= reach.into())
            .min_by(|(_, a), (_, b)| gap(a).total_cmp(&gap(b)))
            .map(|(index, _)| index)
    }

    /// The selected connector is meant by a press here, although a shape is below it: the
    /// line itself, or its words.
    pub(super) fn line_is_at(&self, point: ScenePoint) -> bool {
        let Some(line) = self.line() else {
            return false;
        };
        let at = |p: ScenePoint| (p.x(), p.y());
        let reach = ON_SHAPE_PX / self.transform.zoom;
        let mut labels = line.labels.iter();
        let page = self.active_page_summary();
        let edge = page.and_then(|page| page.edges.iter().find(|e| e.id == line.edge));
        labels.any(|label| hit_test_rotated_rect(point, *label, 0.0))
            || edge.is_some_and(|edge| {
                let mut parts = edge.points.windows(2);
                parts.any(|w| is_near_line(at(point), at(w[0]), at(w[1]), reach))
            })
    }

    /// Take hold of a handle, or without one of what is at `point`.
    pub fn begin_line(
        &mut self,
        index: Option<usize>,
        point: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        let (page, edge) = self.line_target().ok_or(WebErrorCode::Permission)?;
        self.chosen();
        let hold = index.and_then(|index| self.hold_at(index));
        let hold = hold.unwrap_or(LineHold {
            handle: None,
            at: point,
            rev: self.shown_rev(),
        });
        self.line.focus = Some(hold);
        let target = SceneTarget::Edge { page, edge };
        let rev = self.expected_rev();
        self.gesture = Some(Gesture::begin_line(target, hold, point, rev, pointer_id));
        Ok(())
    }

    /// What a drag of a connector does when it ends as it is now.
    pub(super) fn line_drag(&self, gesture: Gesture) -> Option<LineMove> {
        let GestureKind::Line { hold, input } = gesture.kind else {
            return None;
        };
        let DragInput {
            shift, alt, grid, ..
        } = input;
        let act = LineAct::Drag {
            to: gesture.latest,
            grid: (grid * NEAR_PARTS) as u32,
            level: shift,
            loose: alt,
        };
        gesture.started.then_some(self.line_move(hold, act)?)
    }

    fn line_move(&self, hold: LineHold, act: LineAct) -> Option<LineMove> {
        let (page, edge) = self.line_target()?;
        Some(LineMove {
            page,
            edge,
            hold,
            pixel: self.pixel(),
            act,
        })
    }

    /// The edit of a key on the handle that has the focus.
    pub fn line_key(&self, act: LineAct) -> Option<SceneOp> {
        let focus = self.line.focus.filter(|_| self.gesture.is_none())?;
        self.line_move(focus, act).map(SceneOp::Line)
    }

    /// The arrow keys on a selected connector move its free ends and its bends.
    pub fn nudge_line(&self, dx: f32, dy: f32) -> Option<SceneOp> {
        let (page, edge) = self.line_target()?;
        Some(SceneOp::Move {
            target: SceneTarget::Edge { page, edge },
            delta: SceneDelta::new(dx, dy).ok()?,
        })
    }

    /// Move the page so far that the handle with the focus is in a view of `w` by `h`. False
    /// when it is there already.
    pub fn show_line_focus(&mut self, w: f32, h: f32) -> bool {
        const ROOM_PX: f32 = 24.0;
        let focus = self.line_focus().and_then(|i| self.line_marks().get(i));
        let Some(at) = focus.map(|mark| mark.at) else {
            return false;
        };
        let t = &mut self.transform;
        let off = |at: f32, pan: f32, size: f32| {
            let shown = (at - pan) * t.zoom;
            let room = ROOM_PX.min(size * 0.5);
            (shown - shown.clamp(room, size - room)) / t.zoom
        };
        let (dx, dy) = (off(at.x(), t.pan_x, w), off(at.y(), t.pan_y, h));
        let moves = dx.abs().max(dy.abs()) > 0.01;
        moves && t.pan_by(dx, dy).is_ok()
    }

    /// What a handle is, and what an end is attached to.
    pub fn line_name(&self, mark: &LineMark, s: &LocaleStrings) -> String {
        let number = |text: &str, i: u32| text.replace("{n}", &(i + 1).to_string());
        let name = match mark.handle {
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
            LineHandle::Start => &s.line_start,
            LineHandle::End => &s.line_end,
        };
        let Some(node) = mark.node else {
            return s.line_free.replace("{end}", name);
        };
        let page = self.active_page_summary();
        let node = page.and_then(|page| page.nodes.iter().find(|n| n.id == node));
        let words = node.map(|node| node.label.split_whitespace());
        let words: Vec<_> = words.into_iter().flatten().collect();
        let shape = if words.is_empty() {
            s.line_unnamed.clone()
        } else {
            words.join(" ")
        };
        let text = match mark.point {
            [0, _] => s.line_attached.clone(),
            [n, count] => s
                .line_at_point
                .replace("{n}", &n.to_string())
                .replace("{count}", &count.to_string()),
        };
        // The words of the shape come last: they may have braces of their own.
        text.replace("{end}", name).replace("{shape}", &shape)
    }
}

fn hold_of(mark: &LineMark, rev: u32) -> LineHold {
    LineHold {
        handle: Some(mark.handle),
        at: mark.at,
        rev,
    }
}

/// How a handle looks, for the style sheet and the tests.
pub fn look_name(look: LineLook) -> &'static str {
    match look {
        LineLook::Free => "free",
        LineLook::Attached => "attached",
        LineLook::Leg => "leg",
        LineLook::Bend => "bend",
        LineLook::Level => "level",
        LineLook::Upright => "upright",
    }
}
