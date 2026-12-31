//! Shared scene projection, CSS-to-page inverse transforms, grid & object snapping,
//! arrow/Shift+arrow nudging, and reversible pointer gestures (move, resize, rotate,
//! and port-to-port connect) for Rosoom diagrams and Shara2e7 slides (`S01-06`).
//!
//! No engine crates are linked here: this module operates purely on finite protocol
//! coordinates and emits one revision-bound [`SceneOp`] on pointer release.

use crate::commands::{StepKey, StepLine};
use crate::graphemes::diff_edit;
use crate::overlay::is_rtl_text;
use crate::small::{angle_of, distance, sin_cos};
use maktab_protocol::web::line::{LineHold, LineRoute};
use maktab_protocol::web::look::{Look, LookChange};
use maktab_protocol::web::scene::{
    is_near_line, text_sum, PortRef, SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect,
    SceneTarget, TextPlace, TextStyle, TypeJoin, TypedText,
};
use maktab_protocol::web::WebErrorCode;
use std::borrow::Cow;

/// Minimum and maximum supported canvas zoom scale.
pub const MIN_SCENE_ZOOM: f32 = 0.1;
pub const MAX_SCENE_ZOOM: f32 = 8.0;
/// Default object-alignment snap tolerance in page CSS pixels.
pub const OBJECT_SNAP_TOLERANCE_PX: f32 = 8.0;
/// Normal keyboard arrow nudge step (CSS pixels).
pub const ARROW_NUDGE_PX: f32 = 10.0;
/// Large keyboard Shift+arrow nudge step (CSS pixels).
pub const ARROW_NUDGE_SHIFT_PX: f32 = 40.0;

/// Single invertible CSS-to-page transform shared by canvas overlays and hit-testing.
///
/// Maps page coordinates `(px, py)` to CSS screen coordinates `(sx, sy)` via:
/// `sx = origin_x + (px - pan_x) * zoom`
/// `sy = origin_y + (py - pan_y) * zoom`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneTransform {
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub origin_x: f32,
    pub origin_y: f32,
}

impl Default for SceneTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            origin_x: 0.0,
            origin_y: 0.0,
        }
    }
}

impl SceneTransform {
    pub fn validate(&self) -> Result<(), WebErrorCode> {
        if ![
            self.zoom,
            self.pan_x,
            self.pan_y,
            self.origin_x,
            self.origin_y,
        ]
        .iter()
        .all(|v| v.is_finite())
            || !(MIN_SCENE_ZOOM..=MAX_SCENE_ZOOM).contains(&self.zoom)
        {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(())
    }

    pub fn set_zoom(&mut self, next: f32) -> Result<(), WebErrorCode> {
        if !next.is_finite() {
            return Err(WebErrorCode::BadFrame);
        }
        self.zoom = next.clamp(MIN_SCENE_ZOOM, MAX_SCENE_ZOOM);
        Ok(())
    }

    pub fn pan_by(&mut self, dx_page: f32, dy_page: f32) -> Result<(), WebErrorCode> {
        if !dx_page.is_finite() || !dy_page.is_finite() {
            return Err(WebErrorCode::BadFrame);
        }
        self.pan_x = (self.pan_x + dx_page).clamp(-50_000.0, 50_000.0);
        self.pan_y = (self.pan_y + dy_page).clamp(-50_000.0, 50_000.0);
        Ok(())
    }

    /// Zoom by `factor` around the screen point `at`, which stays over the same page
    /// point, as Ctrl+wheel and pinching do.
    pub fn zoom_at(&mut self, factor: f32, at: ScenePoint) -> Result<(), WebErrorCode> {
        let before = self.screen_to_page(at)?;
        self.set_zoom(self.zoom * factor)?;
        let after = self.screen_to_page(at)?;
        self.pan_by(before.x() - after.x(), before.y() - after.y())
    }

    /// Pinch-zoom by `factor` while moving the midpoint from `from` to `to`, keeping the
    /// page point under `from` directly under `to`.
    pub fn pinch(
        &mut self,
        factor: f32,
        from: ScenePoint,
        to: ScenePoint,
    ) -> Result<(), WebErrorCode> {
        self.zoom_at(factor, from)?;
        self.pan_by(
            (from.x() - to.x()) / self.zoom,
            (from.y() - to.y()) / self.zoom,
        )
    }

    /// Show the whole `page_w` by `page_h` page, centred, in a `view_w` by `view_h` view.
    pub fn fit(&mut self, page_w: f32, page_h: f32, view_w: f32, view_h: f32) {
        if !(page_w > 0.0 && page_h > 0.0 && view_w > 0.0 && view_h > 0.0) {
            return;
        }
        let margin = 16.0;
        let zoom = ((view_w - margin * 2.0) / page_w)
            .min((view_h - margin * 2.0) / page_h)
            .clamp(MIN_SCENE_ZOOM, MAX_SCENE_ZOOM);
        self.zoom = zoom;
        self.origin_x = 0.0;
        self.origin_y = 0.0;
        self.pan_x = (page_w - view_w / zoom) * 0.5;
        self.pan_y = (page_h - view_h / zoom) * 0.5;
    }

    /// Forward transform: page coordinates -> CSS screen coordinates.
    pub fn page_to_screen(&self, page: ScenePoint) -> Result<ScenePoint, WebErrorCode> {
        self.validate()?;
        let sx = self.origin_x + (page.x() - self.pan_x) * self.zoom;
        let sy = self.origin_y + (page.y() - self.pan_y) * self.zoom;
        ScenePoint::new(sx, sy)
    }

    /// Exact inverse transform: CSS screen coordinates -> page coordinates.
    pub fn screen_to_page(&self, screen: ScenePoint) -> Result<ScenePoint, WebErrorCode> {
        self.validate()?;
        let px = self.pan_x + (screen.x() - self.origin_x) / self.zoom;
        let py = self.pan_y + (screen.y() - self.origin_y) / self.zoom;
        ScenePoint::new(px, py)
    }

    /// Transform a page rectangle into CSS screen coordinates.
    pub fn rect_to_screen(&self, rect: SceneRect) -> Result<SceneRect, WebErrorCode> {
        self.validate()?;
        let top_left = self.page_to_screen(ScenePoint::new(rect.x(), rect.y())?)?;
        SceneRect::new(
            top_left.x(),
            top_left.y(),
            rect.w() * self.zoom,
            rect.h() * self.zoom,
        )
    }
}

/// Rotate `(x, y)` around `(cx, cy)` by `degrees` clockwise (matching canvas/SVG/Rosoom).
pub fn rotate_point(pt: (f32, f32), center: (f32, f32), degrees: f32) -> (f32, f32) {
    let rad = degrees.to_radians();
    let (s, c) = sin_cos(rad);
    let dx = pt.0 - center.0;
    let dy = pt.1 - center.1;
    (center.0 + dx * c - dy * s, center.1 + dx * s + dy * c)
}

/// Rotation-aware hit-test against a page-space rectangle rotated around its center.
pub fn hit_test_rotated_rect(point: ScenePoint, rect: SceneRect, rotation_deg: f32) -> bool {
    if !rotation_deg.is_finite() {
        return false;
    }
    let center = (rect.x() + rect.w() * 0.5, rect.y() + rect.h() * 0.5);
    let (lx, ly) = if rotation_deg.abs() > 0.01 {
        rotate_point((point.x(), point.y()), center, -rotation_deg)
    } else {
        (point.x(), point.y())
    };
    lx >= rect.x() && lx <= rect.x() + rect.w() && ly >= rect.y() && ly <= rect.y() + rect.h()
}

/// `point` is no further than `reach` from the line between two corners of `rect`, turned
/// about the middle. The line `rises` or falls from left to right.
pub fn hit_test_diagonal(
    point: ScenePoint,
    (rect, deg): (SceneRect, f32),
    rises: bool,
    reach: f32,
) -> bool {
    let (left, right) = (rect.x(), rect.x() + rect.w());
    let (top, bottom) = (rect.y(), rect.y() + rect.h());
    let center = ((left + right) * 0.5, (top + bottom) * 0.5);
    let (start, end) = if rises { (bottom, top) } else { (top, bottom) };
    let point = rotate_point((point.x(), point.y()), center, -deg);
    is_near_line(point, (left, start), (right, end), reach)
}

/// All of the turned rectangle `inner` lies on the turned rectangle `outer`, give or take
/// half a unit.
pub fn surrounds(outer: (SceneRect, f32), inner: (SceneRect, f32)) -> bool {
    let (rect, deg) = inner;
    let (hw, hh) = (rect.w() * 0.5, rect.h() * 0.5);
    let center = (rect.x() + hw, rect.y() + hh);
    let (dx, dy) = ((hw - 0.5).max(0.0), (hh - 0.5).max(0.0));
    [(-dx, -dy), (dx, -dy), (dx, dy), (-dx, dy)]
        .into_iter()
        .all(|(x, y)| {
            let (x, y) = rotate_point((center.0 + x, center.1 + y), center, deg);
            ScenePoint::new(x, y)
                .is_ok_and(|corner| hit_test_rotated_rect(corner, outer.0, outer.1))
        })
}

/// Snap a coordinate value to `grid` when `grid > 0.0`.
pub fn snap_value(value: f32, grid: f32) -> f32 {
    if !value.is_finite() || !grid.is_finite() || grid <= 0.0 {
        return value;
    }
    (value / grid).round() * grid
}

/// Snap a page-space point to `grid` when `grid > 0.0`.
pub fn snap_point(point: ScenePoint, grid: f32) -> Result<ScenePoint, WebErrorCode> {
    ScenePoint::new(snap_value(point.x(), grid), snap_value(point.y(), grid))
}

/// Alignment guide emitted when object snapping locks onto a sibling edge or center.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SnapGuide {
    Vertical(f32),
    Horizontal(f32),
}

/// Snap a candidate rectangle position `(x, y)` of size `(w, h)` against sibling `others`
/// (left, center, right / top, center, bottom within `tolerance`), falling back to `grid`.
/// Returns `(snapped_x, snapped_y, active_guides)`.
pub fn snap_rect_to_objects_and_grid(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    others: &[SceneRect],
    grid: f32,
    tolerance: f32,
) -> (f32, f32, Vec<SnapGuide>) {
    let mut guides = Vec::new();
    let cand_xs = [x, x + w * 0.5, x + w];
    let cand_ys = [y, y + h * 0.5, y + h];

    let mut best_dx: Option<(f32, f32)> = None; // (delta, guide_x)
    let mut best_dy: Option<(f32, f32)> = None; // (delta, guide_y)

    if tolerance.is_finite() && tolerance > 0.0 {
        for other in others {
            let other_xs = [
                other.x(),
                other.x() + other.w() * 0.5,
                other.x() + other.w(),
            ];
            for &cx in &cand_xs {
                for &ox in &other_xs {
                    let d = ox - cx;
                    if d.abs() <= tolerance && best_dx.is_none_or(|(b, _)| d.abs() < b.abs()) {
                        best_dx = Some((d, ox));
                    }
                }
            }
            let other_ys = [
                other.y(),
                other.y() + other.h() * 0.5,
                other.y() + other.h(),
            ];
            for &cy in &cand_ys {
                for &oy in &other_ys {
                    let d = oy - cy;
                    if d.abs() <= tolerance && best_dy.is_none_or(|(b, _)| d.abs() < b.abs()) {
                        best_dy = Some((d, oy));
                    }
                }
            }
        }
    }

    let snapped_x = match best_dx {
        Some((dx, gx)) => {
            guides.push(SnapGuide::Vertical(gx));
            x + dx
        }
        None => snap_value(x, grid),
    };
    let snapped_y = match best_dy {
        Some((dy, gy)) => {
            guides.push(SnapGuide::Horizontal(gy));
            y + dy
        }
        None => snap_value(y, grid),
    };
    (snapped_x, snapped_y, guides)
}

/// Map Arrow keys (with optional Shift for larger step) to page-space `(dx, dy)` nudge delta.
pub fn arrow_nudge_delta(key: &str, shift: bool) -> Option<(f32, f32)> {
    let step = if shift {
        ARROW_NUDGE_SHIFT_PX
    } else {
        ARROW_NUDGE_PX
    };
    arrow_delta(key, step)
}

/// The way an arrow key moves something, `step` far.
pub fn arrow_delta(key: &str, step: f32) -> Option<(f32, f32)> {
    match key {
        "ArrowUp" => Some((0.0, -step)),
        "ArrowDown" => Some((0.0, step)),
        "ArrowLeft" => Some((-step, 0.0)),
        "ArrowRight" => Some((step, 0.0)),
        _ => None,
    }
}

/// Validate that a rectangle is finite and fits inside page bounds with an optional margin.
pub fn validate_page_bounds(rect: SceneRect, page_w: f32, page_h: f32) -> Result<(), WebErrorCode> {
    if !page_w.is_finite() || !page_h.is_finite() || page_w <= 0.0 || page_h <= 0.0 {
        return Err(WebErrorCode::BadFrame);
    }
    if rect.x() < -page_w
        || rect.y() < -page_h
        || rect.x() + rect.w() > page_w * 2.0
        || rect.y() + rect.h() > page_h * 2.0
    {
        return Err(WebErrorCode::Limit);
    }
    Ok(())
}

/// Text being typed, next to the text the document holds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TextDraft {
    /// What the user sees where they type.
    pub text: String,
    saved: String,
    /// What the letters in the field were typed on, when the document has made another
    /// text of it and a word being composed keeps the field from showing that.
    under: Option<String>,
    /// Replies older than this revision still carry the text from before the commit.
    sent_rev: Option<u32>,
    /// The caret is in the text, on the page.
    pub open: bool,
    /// How the engine draws the text. It is asked when the caret goes in.
    pub style: Option<TextStyle>,
    /// Something was changed after the engine said that, so it can be drawn otherwise now.
    style_is_old: bool,
    /// A word is being composed with an input method.
    pub composing: bool,
    /// All of the old text was replaced, so the direction follows the new one.
    anew: bool,
    /// The next edit belongs to the same typing as the last one.
    joins: bool,
    /// Where in `saved` the last edits put their letters.
    run: Option<(u32, u32)>,
    /// The text is not sent by itself as it is.
    held: bool,
    /// The document cannot take the text as it is, so sending it again is no use.
    rejected: bool,
}

/// The number of the edit `sent`, once the one with the number `rev` turned out to change
/// nothing and was not made.
pub fn one_less(sent: u32, rev: u32) -> u32 {
    if sent >= rev {
        sent.saturating_sub(1)
    } else {
        sent
    }
}

/// A text the caret has left while the document did not have it yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeftText {
    pub place: TextPlace,
    pub text: String,
    /// Revision that has all of it.
    pub rev: u32,
    /// The document refused the text as it is.
    pub refused: bool,
}

/// The text `op` is typed in.
pub fn typed_place(op: &SceneOp) -> Option<TextPlace> {
    match op {
        SceneOp::Type(edit) => Some(edit.place),
        _ => None,
    }
}

/// How many letters of a text name it.
const NAME_LETTERS: usize = 40;

/// A text typed earlier that is to be shown again, as it is named to the user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitingText {
    /// The beginning of its first line with letters.
    pub name: String,
    /// Number of its slide in a deck, counted from 1.
    pub slide: Option<usize>,
    /// The document refused it as it is.
    pub refused: bool,
    /// It cannot be shown: its slide cannot be loaded.
    pub stuck: bool,
}

impl WaitingText {
    pub fn new(text: &LeftText, slide: Option<usize>, stuck: bool) -> Self {
        let line = text
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty());
        let mut letters = line.unwrap_or_default().chars();
        let mut name: String = letters.by_ref().take(NAME_LETTERS).collect();
        if letters.next().is_some() {
            name.push('…');
        }
        Self {
            name,
            slide,
            refused: text.refused,
            stuck,
        }
    }
}

/// `op` changes or removes something that is there: from the keyboard and the toolbar,
/// what is selected.
pub fn acts_on_selected(op: &SceneOp) -> bool {
    matches!(
        op.deed(),
        SceneOp::Move { .. }
            | SceneOp::Resize { .. }
            | SceneOp::Rotate { .. }
            | SceneOp::Label { .. }
            | SceneOp::DeleteTarget { .. }
            | SceneOp::Connect { .. }
            | SceneOp::BringToFront { .. }
            | SceneOp::SendToBack { .. }
            | SceneOp::Format { .. }
            | SceneOp::FormatAll { .. }
            | SceneOp::Bend { .. }
            | SceneOp::RemoveBend { .. }
            | SceneOp::SetEnd { .. }
            | SceneOp::Line(_)
            | SceneOp::DuplicateSlide { .. }
            | SceneOp::DeleteSlide { .. }
            | SceneOp::SetSlideHidden { .. }
    )
}

/// Edits the document did not take: a refused one, and the ones sent after it.
#[derive(Clone, Debug, Default)]
pub struct Refusal {
    /// The text the refused edit was typed in.
    pub place: Option<TextPlace>,
    /// More was typed in that text since. Without it the text was refused as it is.
    pub typed_since: bool,
    /// The edit was made to another text than the document holds. The text may be fine.
    pub misplaced: bool,
    /// What goes on without the refused edit.
    pub again: Vec<SceneOp>,
    /// Texts with an edit that does not go on. `None` when nobody knows which.
    dropped: Option<Vec<TextPlace>>,
}

impl Refusal {
    /// `ops` starts with the refused edit. Behind a refused text everything goes on up
    /// to the first Undo or Redo, which would now take back something else: what an edit
    /// adds, moves or removes is named without regard to any text. Behind another edit
    /// only text typed elsewhere goes on, and not past an edit that adds, removes or
    /// takes back something, because what was typed after that may belong to what is not
    /// there. A text goes on with all that was typed in it or not at all: its box then
    /// keeps it and sends it anew.
    pub fn new(ops: Vec<SceneOp>, code: WebErrorCode) -> Self {
        let place = ops.first().and_then(typed_place);
        let typed_since = ops
            .iter()
            .skip(1)
            .any(|op| place.is_some() && typed_place(op) == place);
        let goes_on = |op: &SceneOp| match op.deed() {
            SceneOp::Undo | SceneOp::Redo => false,
            SceneOp::Type(_)
            | SceneOp::Move { .. }
            | SceneOp::Resize { .. }
            | SceneOp::Rotate { .. }
            | SceneOp::BringToFront { .. }
            | SceneOp::SendToBack { .. }
            | SceneOp::Format { .. }
            | SceneOp::FormatAll { .. } => true,
            _ => place.is_some(),
        };
        let known = !ops.is_empty();
        let mut again: Vec<SceneOp> = ops.into_iter().skip(1).collect();
        let end = again.iter().position(|op| !goes_on(op));
        let tail = again.split_off(end.unwrap_or(again.len()));
        let dropped: Vec<TextPlace> = tail.iter().filter_map(typed_place).chain(place).collect();
        again.retain(|op| match typed_place(op) {
            None => place.is_some(),
            Some(typed) => !dropped.contains(&typed),
        });
        Self {
            place,
            typed_since,
            misplaced: code == WebErrorCode::Conflict,
            again,
            dropped: known.then_some(dropped),
        }
    }

    /// Whether an edit of the text of `place` was dropped. A text that is neither dropped
    /// nor sent again is in the document already, and only the news of it is on its way.
    fn drops(&self, place: TextPlace) -> bool {
        self.dropped
            .as_ref()
            .is_none_or(|dropped| dropped.contains(&place))
    }

    /// What happens to `draft`, the text of `place` that is being typed. The document
    /// holds `now` there.
    pub fn settle(&self, draft: &mut TextDraft, place: TextPlace, now: &str) {
        if self.place == Some(place) {
            let as_it_is = !self.typed_since && !draft.is_unsaved();
            if as_it_is && self.misplaced {
                return draft.refused(now);
            }
            draft.put_back(draft.text.clone(), now, as_it_is);
        } else if draft.sent_rev.is_some() && self.drops(place) {
            if self.dropped.is_some() {
                // Nothing is wrong with this text: it goes out again from its box.
                draft.put_back(draft.text.clone(), now, false);
            } else {
                draft.refused(now);
            }
        }
    }

    /// Sort the texts the caret has left: the ones that go on stay. The refused one comes
    /// back, and so does one that was dropped with it, which can be sent from its box.
    pub fn sort(&self, left: &mut Vec<LeftText>, back: &mut Vec<LeftText>) {
        for mut text in std::mem::take(left) {
            if !self.drops(text.place) {
                left.push(text);
            } else {
                text.refused = self.place == Some(text.place) && !self.typed_since;
                back.push(text);
            }
        }
    }
}

/// Take the text of `place` out of the ones the caret has left.
pub fn take_left(left: &mut Vec<LeftText>, place: TextPlace) -> Option<LeftText> {
    let at = left.iter().position(|text| text.place == place)?;
    Some(left.remove(at))
}

/// How many of `ops` change something else than a text.
pub fn count_other_edits(ops: &[SceneOp]) -> usize {
    ops.iter().filter(|op| typed_place(op).is_none()).count()
}

/// `text` as a text field of the page holds it. The field knows one kind of line break,
/// and a file can have others.
pub fn in_field(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        text.into()
    }
}

/// Where byte `at` of the text `old` is in `new`, which the document made of it. The rows
/// of a list may have got other marks, and those are at the start of a row. The desktop
/// has the same rule.
pub fn follow(old: &str, new: &str, at: usize) -> usize {
    let head = old.get(..at).unwrap_or(old);
    if new.starts_with(head) {
        return head.len();
    }
    let row = head.matches('\n').count();
    let rest = &old[head.len()..];
    let to_end = rest.find('\n').unwrap_or(rest.len());
    let mut start = 0;
    for (i, line) in new.split('\n').enumerate() {
        if i == row {
            let mut at = start + line.len().saturating_sub(to_end);
            while !new.is_char_boundary(at) {
                at -= 1;
            }
            return at;
        }
        start += line.len() + 1;
    }
    new.len()
}

/// [`follow`] for a place in a text field, which counts in UTF-16.
pub fn follow_in_field(old: &str, new: &str, at: u32) -> u32 {
    let mut units = 0;
    let byte = old.char_indices().find(|(_, c)| {
        let here = units;
        units += c.len_utf16() as u32;
        here >= at
    });
    let to = follow(old, new, byte.map_or(old.len(), |(byte, _)| byte));
    new[..to].encode_utf16().count() as u32
}

/// `now` with what was typed in `under` to make `text` of it. The document made `now` of
/// `under` meanwhile. When it has other rows the places are not known, and `text` stays.
fn typed_on(under: &str, text: &str, now: &str) -> String {
    let Some(edit) = diff_edit(under, text, 0) else {
        return now.to_owned();
    };
    let rows = |text: &str| text.matches('\n').count();
    if rows(under) != rows(now) {
        return text.to_owned();
    }
    let start = follow(under, now, edit.start as usize);
    let end = follow(under, now, edit.end as usize).max(start);
    [&now[..start], edit.text.as_str(), &now[end..]].concat()
}

impl TextDraft {
    /// Show the text of a newly selected item.
    pub fn load(&mut self, text: &str) {
        *self = Self {
            text: text.to_owned(),
            saved: text.to_owned(),
            ..Self::default()
        };
    }

    pub fn is_unsaved(&self) -> bool {
        self.text != self.saved
    }

    /// Put the caret in the text. `anew` when the first key replaces all of it.
    pub fn open(&mut self, anew: bool) {
        if self.style_is_old && !self.open {
            // The field would stand where the text was. The page shows it until the engine
            // has answered.
            self.style = None;
        }
        self.open = true;
        self.joins = false;
        self.anew = anew || !has_letters(&self.text);
    }

    /// The engine said how it draws the text. `is_last`: nothing on its way changes
    /// that.
    pub fn is_drawn(&mut self, style: TextStyle, is_last: bool) {
        self.style = Some(style);
        self.style_is_old = !is_last;
    }

    /// An edit was sent that can give the text another place or look.
    pub fn can_look_otherwise(&mut self) {
        self.style_is_old = true;
    }

    /// Something else was changed. What is typed next is a new undo step.
    pub fn end_step(&mut self) {
        self.joins = false;
    }

    /// The caret left the text. What is typed next is a new undo step. A text the
    /// document could not take stays in sight.
    pub fn close(&mut self) {
        self.open &= self.rejected;
        self.composing = false;
        self.joins = false;
        self.catch_up();
    }

    /// The text cannot be typed in any more.
    pub fn lock(&mut self) {
        self.close();
        self.open = false;
    }

    /// The document does not have the text, or a word is being composed in it.
    pub fn is_busy(&self) -> bool {
        self.composing || self.is_unsaved()
    }

    /// The field now reads `text`. A text that is only entered and left stays as it is,
    /// also when the field shows its line breaks in its own way.
    pub fn typed(&mut self, text: String) {
        if in_field(&self.text) != text {
            self.change(text);
        }
        self.catch_up();
    }

    fn change(&mut self, text: String) {
        // Nothing of the old text is left: it is written anew.
        self.anew |= !has_letters(&text)
            || diff_edit(&self.text, &text, 0)
                .is_some_and(|edit| edit.start == 0 && edit.end as usize == self.text.len());
        if self.text != text {
            self.held = false;
            self.rejected = false;
        }
        self.text = text;
    }

    /// Put what was typed on the text the document made meanwhile, now that no word is
    /// being composed.
    fn catch_up(&mut self) {
        if self.composing {
            return;
        }
        if let Some(under) = self.under.take() {
            self.text = typed_on(&under, &self.text, &self.saved);
        }
    }

    /// The text to look after when another item is selected now: the document at `rev`
    /// does not have it yet.
    pub fn leave(&self, place: TextPlace, rev: u32) -> Option<LeftText> {
        let sent = self.sent_rev.filter(|sent| *sent > rev)?;
        Some(LeftText {
            place,
            text: self.saved.clone(),
            rev: sent,
            refused: false,
        })
    }

    /// Show a text the caret had left and that is still on its way.
    pub fn resume(&mut self, left: LeftText) {
        self.load(&left.text);
        self.sent_rev = Some(left.rev);
    }

    /// The edits on their way were sent anew, the last of them as revision `rev`.
    pub fn sent_as(&mut self, rev: u32) {
        self.sent_rev = Some(rev);
    }

    /// See [`one_less`].
    pub fn skips(&mut self, rev: u32) {
        self.sent_rev = self.sent_rev.map(|sent| one_less(sent, rev));
    }

    /// The document, which holds `now`, did not take `text`. When it refused the text
    /// `as_it_is`, the text stays here until it is changed or taken back. Else it is
    /// sent again.
    pub fn put_back(&mut self, text: String, now: &str, as_it_is: bool) {
        self.text = text;
        self.refused(now);
        self.rejected = as_it_is && self.is_unsaved();
        self.held = self.rejected;
        if self.rejected {
            self.open(self.anew);
        }
    }

    /// The document does not have all of the text yet.
    pub fn is_on_its_way(&self) -> bool {
        self.sent_rev.is_some()
    }

    pub fn is_rejected(&self) -> bool {
        self.rejected
    }

    /// Give up the text the document could not take.
    pub fn take_back(&mut self) {
        if self.rejected {
            self.text.clone_from(&self.saved);
            self.under = None;
            self.held = false;
            self.rejected = false;
            self.lock();
        }
    }

    /// Something typed is waiting to be sent, and may be sent without being asked to:
    /// a word still being composed and a text that was refused stay here.
    pub fn is_waiting(&self) -> bool {
        self.is_unsaved() && !self.composing && !self.held
    }

    /// The document has no room for the text. It stays here until it is shortened.
    pub fn hold_if_long(&mut self, place: TextPlace) -> bool {
        let long = self.is_unsaved() && self.text.len() > place.max_bytes();
        if long {
            self.held = true;
            self.rejected = true;
        }
        long
    }

    /// The direction of a text written anew. An old text keeps its own.
    fn new_rtl(&self) -> Option<bool> {
        (self.anew && has_letters(&self.text)).then(|| is_rtl_text(&self.text))
    }

    /// The direction the text will have on the page.
    pub fn is_rtl(&self) -> bool {
        self.new_rtl()
            .or(self.style.map(|style| style.rtl))
            .unwrap_or_else(|| is_rtl_text(&self.text))
    }

    /// The document at `rev` holds `text` for the item that is still selected. The box
    /// follows it, after an Undo for example, unless the user is typing. What the document
    /// made of the last edit is followed then too: a list can have got other numbers.
    pub fn sync(&mut self, text: &str, rev: u32) {
        if self.sent_rev.is_some_and(|sent| rev < sent) {
            return;
        }
        let own = self.sent_rev.take().is_some();
        if self.saved == text {
            return;
        }
        let follows = own || self.composing || !self.is_unsaved();
        let old = std::mem::replace(&mut self.saved, text.to_owned());
        self.run = None;
        if follows {
            if self.under.is_none() {
                self.under = Some(old);
            }
            self.catch_up();
        }
    }

    /// Take what was typed to send it: only what changed since the last time. `rev` is
    /// the revision the edit will produce.
    pub fn commit(&mut self, place: TextPlace, rev: u32) -> Option<SceneOp> {
        let edit = diff_edit(&self.saved, &self.text, 0)?;
        let len = edit.text.len() as u32;
        let run = self
            .run
            .filter(|(from, to)| self.joins && edit.start <= *to && edit.end >= *from);
        let join = match (self.joins, run) {
            (false, _) => TypeJoin::New,
            (true, None) => TypeJoin::Step,
            (true, Some(_)) => TypeJoin::Run,
        };
        let (from, to) = run.unwrap_or((edit.start, edit.end));
        self.run = Some((
            from.min(edit.start),
            to.max(edit.end) - (edit.end - edit.start) + len,
        ));
        self.joins = true;
        let op = SceneOp::Type(TypedText {
            place,
            base: text_sum(&self.saved),
            start: edit.start,
            end: edit.end,
            text: edit.text,
            rtl: self.new_rtl(),
            join,
            steps: 1,
        });
        self.saved.clone_from(&self.text);
        self.under = None;
        self.sent_rev = Some(rev);
        Some(op)
    }

    /// The edit was refused: the box keeps the typed text, still unsaved.
    pub fn refused(&mut self, document_text: &str) {
        self.saved = document_text.to_owned();
        self.under = None;
        self.sent_rev = None;
        self.run = None;
        self.held = self.is_unsaved();
    }
}

/// The name of what is not saved, the furthest from the file first. Empty for nothing.
pub fn unsaved_kind(typed: bool, sent: bool, edited: bool) -> &'static str {
    match (typed, sent, edited) {
        (true, ..) => "typed",
        (_, true, _) => "sent",
        (.., true) => "edit",
        _ => "",
    }
}

/// Where a text is typed: the left and top edge and the width of its field, before it is
/// turned by `deg` around its middle. A shape too narrow for one letter between its
/// margins gets a wider field, or the text and its caret would not be seen at all. The
/// line that is typed in then stays on the `page`, which way ever it is turned.
pub fn field_box(
    rect: SceneRect,
    deg: f32,
    margin: f32,
    letter: f32,
    page: (f32, f32),
) -> (f32, f32, f32) {
    let (x, y, w) = (rect.x(), rect.y(), rect.w());
    if w - 2.0 * margin >= letter {
        return (x, y, w);
    }
    let wide = 6.0 * letter + 2.0 * margin;
    let (sin, cos) = sin_cos(deg.to_radians());
    let inside = |middle: f32, half: f32, size: f32| middle.min(size - half).max(half);
    let middle = x + w / 2.0;
    let across = inside(middle, cos.abs() * wide / 2.0, page.0);
    let center = y + rect.h() / 2.0;
    let down = if sin.abs() > 0.01 {
        inside(center, sin.abs() * wide / 2.0, page.1)
    } else {
        center
    };
    (across - wide / 2.0, y + down - center, wide)
}

fn has_letters(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
}

/// Distance in CSS pixels a pointer travels before a press becomes a drag, so a
/// slightly shaky click never moves, snaps or resizes anything.
pub const DRAG_THRESHOLD_PX: f32 = 4.0;
/// Rotation step while Shift is held.
pub const ROTATE_STEP_DEG: f32 = 15.0;
/// Smallest size a drag can make a shape. A smaller shape keeps its own size.
const MIN_RESIZE_PX: f32 = 24.0;

/// One of the eight handles around a selection: four corners and four sides.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResizeHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl ResizeHandle {
    pub const ALL: [Self; 8] = [
        Self::Nw,
        Self::N,
        Self::Ne,
        Self::E,
        Self::Se,
        Self::S,
        Self::Sw,
        Self::W,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nw => "nw",
            Self::N => "n",
            Self::Ne => "ne",
            Self::E => "e",
            Self::Se => "se",
            Self::S => "s",
            Self::Sw => "sw",
            Self::W => "w",
        }
    }

    /// Which edge moves on each axis: -1 the left or top one, 1 the right or bottom
    /// one, 0 none.
    pub const fn axes(self) -> (i8, i8) {
        match self {
            Self::Nw => (-1, -1),
            Self::N => (0, -1),
            Self::Ne => (1, -1),
            Self::E => (1, 0),
            Self::Se => (1, 1),
            Self::S => (0, 1),
            Self::Sw => (-1, 1),
            Self::W => (-1, 0),
        }
    }
}

/// Keys and scale that go with one pointer move.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragInput {
    /// Shift: keep proportions, turn in 15 degree steps, or move along one axis.
    pub shift: bool,
    /// Alt: no snapping to the grid or to other shapes.
    pub alt: bool,
    /// Ctrl: resize from the centre, which stays where it is.
    pub ctrl: bool,
    /// Grid step in page units; `0.0` for none.
    pub grid: f32,
    /// [`DRAG_THRESHOLD_PX`] in page units; `0.0` starts at once.
    pub threshold: f32,
}

/// Kind of active pointer gesture held on the main thread until release or cancel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GestureKind {
    Move {
        initial: Option<SceneRect>,
    },
    Resize {
        initial: SceneRect,
        handle: ResizeHandle,
        /// Clockwise rotation of the shape, so a handle follows the pointer.
        angle_deg: f32,
    },
    Rotate {
        center: ScenePoint,
        initial_deg: f32,
        start_pointer_deg: f32,
    },
    Connect {
        from: PortRef,
    },
    /// A part of a connector is held, with the keys of the last move.
    Line {
        hold: LineHold,
        input: DragInput,
    },
}

/// Active reversible local drag/resize/rotate/connect ghost held on the main thread
/// until pointer release or cancel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gesture {
    pub target: SceneTarget,
    pub kind: GestureKind,
    pub start: ScenePoint,
    pub latest: ScenePoint,
    pub base_rev: u32,
    /// The only pointer this gesture follows.
    pub pointer_id: Option<i32>,
    /// False until the pointer has passed the threshold; nothing changes before that.
    pub started: bool,
    /// Without a drag, the release takes the target to what is selected, or out of it.
    pub toggles: bool,
    ghost: Option<SceneRect>,
    ghost_deg: Option<f32>,
}

impl Gesture {
    fn with_kind(
        target: SceneTarget,
        kind: GestureKind,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        Self {
            target,
            kind,
            start,
            latest: start,
            base_rev,
            pointer_id,
            started: false,
            toggles: false,
            ghost: None,
            ghost_deg: None,
        }
    }

    pub fn begin(
        target: SceneTarget,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let kind = GestureKind::Move { initial: None };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    pub fn begin_move(
        target: SceneTarget,
        initial: SceneRect,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let kind = GestureKind::Move {
            initial: Some(initial),
        };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    pub fn begin_resize(
        target: SceneTarget,
        (initial, angle_deg): (SceneRect, f32),
        handle: ResizeHandle,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let kind = GestureKind::Resize {
            initial,
            handle,
            angle_deg,
        };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    pub fn begin_rotate(
        target: SceneTarget,
        center: ScenePoint,
        initial_deg: f32,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let kind = GestureKind::Rotate {
            center,
            initial_deg,
            start_pointer_deg: pointer_deg(start, center),
        };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    pub fn begin_connect(
        from: PortRef,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let target = SceneTarget::Node {
            page: from.page,
            node: from.node,
        };
        let kind = GestureKind::Connect { from };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    pub fn begin_line(
        target: SceneTarget,
        hold: LineHold,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let input = DragInput::default();
        let kind = GestureKind::Line { hold, input };
        Self::with_kind(target, kind, start, base_rev, pointer_id)
    }

    /// True when an event of pointer `id` belongs to this gesture.
    pub fn follows(&self, id: i32) -> bool {
        self.pointer_id.is_none_or(|own| own == id)
    }

    /// The item, now at `rect` and turned by `deg`, is where the drag found it. What was
    /// typed or refused meanwhile has not moved it, so the drag still means what it did.
    /// A box that grew with its text has kept a side, a corner or its middle in place.
    pub fn finds(&self, rect: SceneRect, deg: f32) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.25;
        let same = |from: SceneRect| {
            let at = |b: SceneRect, x: f32, y: f32| {
                let center = (b.x() + b.w() * 0.5, b.y() + b.h() * 0.5);
                rotate_point((b.x() + b.w() * x, b.y() + b.h() * y), center, deg)
            };
            let parts = [0.0, 0.5, 1.0];
            parts.iter().any(|&x| {
                parts.iter().any(|&y| {
                    let (was, is) = (at(from, x, y), at(rect, x, y));
                    near(was.0, is.0) && near(was.1, is.1)
                })
            })
        };
        match self.kind {
            GestureKind::Move { initial } => initial.is_some_and(same),
            GestureKind::Resize {
                initial, angle_deg, ..
            } => same(initial) && near(angle_deg, deg),
            // It turns about its middle, wherever that is now.
            GestureKind::Rotate { initial_deg, .. } => near(initial_deg, deg),
            // It holds on to a node, wherever that is.
            GestureKind::Connect { .. } | GestureKind::Line { .. } => true,
        }
    }

    /// Follow the pointer to `latest`. Returns the alignment guides to show.
    pub fn drag(
        &mut self,
        latest: ScenePoint,
        input: DragInput,
        others: &[SceneRect],
    ) -> Result<Vec<SnapGuide>, WebErrorCode> {
        let mut dx = latest.x() - self.start.x();
        let mut dy = latest.y() - self.start.y();
        if !self.started {
            if distance(dx.into(), dy.into()) < input.threshold.into() {
                return Ok(Vec::new());
            }
            self.started = true;
        }
        let grid = if input.alt { 0.0 } else { input.grid };
        match self.kind {
            GestureKind::Move { initial } => {
                let along_x = dx.abs() >= dy.abs();
                if input.shift {
                    if along_x {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                let mut guides = Vec::new();
                let (mut sx, mut sy) = (dx, dy);
                if let Some(rect) = initial {
                    let tolerance = if input.alt {
                        0.0
                    } else {
                        OBJECT_SNAP_TOLERANCE_PX
                    };
                    let (x, y, found) = snap_rect_to_objects_and_grid(
                        rect.x() + dx,
                        rect.y() + dy,
                        rect.w(),
                        rect.h(),
                        others,
                        grid,
                        tolerance,
                    );
                    (sx, sy) = (x - rect.x(), y - rect.y());
                    guides = found;
                } else {
                    (sx, sy) = (snap_value(sx, grid), snap_value(sy, grid));
                }
                if input.shift {
                    // The axis that is held stays where it was, snapped or not.
                    if along_x {
                        sy = 0.0;
                    } else {
                        sx = 0.0;
                    }
                    guides.retain(|g| matches!(g, SnapGuide::Vertical(_)) == along_x);
                }
                self.latest = ScenePoint::new(self.start.x() + sx, self.start.y() + sy)?;
                self.ghost = match initial {
                    Some(r) => Some(SceneRect::new(r.x() + sx, r.y() + sy, r.w(), r.h())?),
                    None => None,
                };
                Ok(guides)
            }
            GestureKind::Resize {
                initial,
                handle,
                angle_deg,
            } => {
                self.latest = latest;
                let from = Resize {
                    proportional: input.shift,
                    centred: input.ctrl,
                    grid,
                };
                let rect = resized_rect(initial, handle, angle_deg, (dx, dy), from)?;
                self.ghost = Some(rect);
                Ok(Vec::new())
            }
            GestureKind::Rotate {
                center,
                initial_deg,
                start_pointer_deg,
            } => {
                self.latest = latest;
                let turned = initial_deg + pointer_deg(latest, center) - start_pointer_deg;
                self.ghost_deg = Some(if input.shift {
                    snap_value(turned, ROTATE_STEP_DEG)
                } else {
                    turned
                });
                Ok(Vec::new())
            }
            GestureKind::Connect { .. } => {
                self.latest = latest;
                Ok(Vec::new())
            }
            GestureKind::Line { hold, .. } => {
                self.kind = GestureKind::Line { hold, input };
                self.latest = latest;
                Ok(Vec::new())
            }
        }
    }

    /// Current reversible ghost offset `(dx, dy)` in page coordinates.
    pub fn ghost_delta(&self) -> (f32, f32) {
        (
            self.latest.x() - self.start.x(),
            self.latest.y() - self.start.y(),
        )
    }

    /// Preview rectangle during a Move or Resize gesture.
    pub fn ghost_rect(&self) -> Option<SceneRect> {
        self.ghost
    }

    /// Preview angle (degrees) during a Rotate gesture.
    pub fn ghost_angle_deg(&self) -> Option<f32> {
        self.ghost_deg
    }

    /// Convert a finished Move/Resize/Rotate gesture into one revision-bound [`SceneOp`].
    pub fn finish(self, current_rev: u32) -> Result<Option<SceneOp>, WebErrorCode> {
        if !self.started {
            return Ok(None);
        }
        if current_rev != self.base_rev {
            return Err(WebErrorCode::Conflict);
        }
        match self.kind {
            GestureKind::Move { .. } => {
                let (dx, dy) = self.ghost_delta();
                if dx.abs() < 0.25 && dy.abs() < 0.25 {
                    return Ok(None);
                }
                Ok(Some(SceneOp::Move {
                    target: self.target,
                    delta: SceneDelta::new(dx, dy)?,
                }))
            }
            GestureKind::Resize { initial, .. } => {
                let Some(next) = self.ghost else {
                    return Ok(None);
                };
                if (next.x() - initial.x()).abs() < 0.25
                    && (next.y() - initial.y()).abs() < 0.25
                    && (next.w() - initial.w()).abs() < 0.25
                    && (next.h() - initial.h()).abs() < 0.25
                {
                    return Ok(None);
                }
                Ok(Some(SceneOp::Resize {
                    target: self.target,
                    bounds: next,
                }))
            }
            GestureKind::Rotate { initial_deg, .. } => {
                let Some(next_deg) = self.ghost_deg else {
                    return Ok(None);
                };
                if (next_deg - initial_deg).abs() < 0.25 {
                    return Ok(None);
                }
                Ok(Some(SceneOp::Rotate {
                    target: self.target,
                    angle: SceneAngle::new(next_deg)?,
                }))
            }
            GestureKind::Connect { .. } | GestureKind::Line { .. } => Ok(None),
        }
    }

    /// Complete a port-to-port Connect gesture against a resolved destination [`PortRef`].
    pub fn finish_connect(
        self,
        current_rev: u32,
        to: PortRef,
    ) -> Result<Option<SceneOp>, WebErrorCode> {
        if !self.started {
            return Ok(None);
        }
        if current_rev != self.base_rev {
            return Err(WebErrorCode::Conflict);
        }
        let GestureKind::Connect { from } = self.kind else {
            return Ok(None);
        };
        if from.page != to.page || (from.node == to.node && from.port == to.port) {
            return Ok(None);
        }
        Ok(Some(SceneOp::Connect {
            from,
            to,
            // Back at its own shape it goes around that: the document sees to it.
            route: LineRoute::Curved,
            label: String::new(),
        }))
    }
}

fn pointer_deg(point: ScenePoint, center: ScenePoint) -> f32 {
    angle_of(point.y() - center.y(), point.x() - center.x()).to_degrees()
}

/// How a resize treats the shape.
#[derive(Clone, Copy)]
struct Resize {
    proportional: bool,
    centred: bool,
    grid: f32,
}

/// New extent of one axis: `dir` is the edge that moves, `delta` how far along the
/// shape's own axis. The moving edge, not the pointer, lands on the grid. From the
/// centre, the opposite edge moves as far the other way.
fn resized_extent(pos: f32, len: f32, dir: i8, delta: f32, how: Resize) -> f32 {
    let min = MIN_RESIZE_PX.min(len);
    let grid = how.grid;
    if how.centred && dir != 0 {
        let half = len * 0.5;
        let centre = pos + half;
        let edge = snap_value(
            centre + f32::from(dir) * (half + f32::from(dir) * delta),
            grid,
        );
        return ((edge - centre).abs() * 2.0).max(min);
    }
    match dir {
        1 => (snap_value(pos + len + delta, grid) - pos).max(min),
        -1 => (pos + len - snap_value(pos + delta, grid)).max(min),
        _ => len,
    }
}

/// Resize `initial`, drawn turned by `angle_deg` around its centre, by dragging
/// `handle` with the page-space `delta`. The opposite corner or side stays put.
fn resized_rect(
    initial: SceneRect,
    handle: ResizeHandle,
    angle_deg: f32,
    delta: (f32, f32),
    how: Resize,
) -> Result<SceneRect, WebErrorCode> {
    let turned = angle_deg
        .rem_euclid(360.0)
        .min(360.0 - angle_deg.rem_euclid(360.0))
        > 0.01;
    // The edges of a turned shape do not run along the grid.
    let how = Resize {
        grid: if turned { 0.0 } else { how.grid },
        ..how
    };
    let (ldx, ldy) = rotate_point(delta, (0.0, 0.0), -angle_deg);
    let (ax, ay) = handle.axes();
    let (w0, h0) = (initial.w(), initial.h());
    let mut w = resized_extent(initial.x(), w0, ax, ldx, how);
    let mut h = resized_extent(initial.y(), h0, ay, ldy, how);
    if how.proportional && ax != 0 && ay != 0 {
        let (sw, sh) = (w / w0, h / h0);
        let scale = if (sw - 1.0).abs() >= (sh - 1.0).abs() {
            sw
        } else {
            sh
        };
        let floor = (MIN_RESIZE_PX.min(w0) / w0).max(MIN_RESIZE_PX.min(h0) / h0);
        let scale = scale.max(floor);
        (w, h) = (w0 * scale, h0 * scale);
    }
    // Keep the opposite corner or side where it is on the page, or the centre.
    let pull = if how.centred { 0.0 } else { 0.5 };
    let shift = (
        f32::from(ax) * (w - w0) * pull,
        f32::from(ay) * (h - h0) * pull,
    );
    let (sx, sy) = rotate_point(shift, (0.0, 0.0), angle_deg);
    let cx = initial.x() + w0 * 0.5 + sx;
    let cy = initial.y() + h0 * 0.5 + sy;
    SceneRect::new(cx - w * 0.5, cy - h * 0.5, w, h)
}

/// Edits this editor sent that the document has not confirmed yet, oldest first,
/// tagged with the revision each edit will produce once applied. What they do to a
/// shape's place, size and turn is shown at once, so a second drag can start where the
/// first one left the shape, before the first one is confirmed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SentEdits {
    ops: Vec<(u32, SceneOp)>,
    /// Undo and Redo that were asked for meanwhile.
    line: StepLine,
    /// Edits up to this revision were answered, but not with a summary that confirms them.
    answered: u32,
}

/// An editor with [`SentEdits`].
pub trait Steps {
    fn sent_edits(&mut self) -> &mut SentEdits;
}

fn is_step(op: &SceneOp) -> bool {
    matches!(op, SceneOp::Undo | SceneOp::Redo)
}

impl SentEdits {
    pub fn push(&mut self, rev: u32, op: SceneOp) {
        if !is_step(&op) {
            // An Undo asked for before this edit is not meant for it.
            self.line.clear();
        }
        self.ops.push((rev, op));
    }

    /// The document reached revision `rev`: drop every edit up to and including it.
    pub fn confirmed(&mut self, rev: u32) {
        self.ops.retain(|(target_rev, _)| *target_rev > rev);
    }

    /// The edit with the number `rev` changes nothing and was not made. Those after it go on.
    pub fn skips(&mut self, rev: u32) {
        self.ops.retain(|(sent, _)| *sent != rev);
        for (sent, _) in &mut self.ops {
            *sent = one_less(*sent, rev);
        }
        self.answered = one_less(self.answered, rev);
    }

    /// An edit was refused. The ones sent after it were dropped with it.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn len(&self) -> u32 {
        self.ops.len() as u32
    }

    /// Revision of the newest edit still on its way, if any.
    pub fn latest_rev(&self) -> Option<u32> {
        self.ops.last().map(|(rev, _)| *rev)
    }

    /// Only the newest edit, to show it over what already shows the older ones.
    pub fn newest(&self) -> Self {
        Self {
            ops: self.ops.last().cloned().into_iter().collect(),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Nothing but letters is on its way. In a diagram they move nothing.
    pub fn only_type(&self) -> bool {
        self.ops
            .iter()
            .all(|(_, op)| matches!(op, SceneOp::Type(_)))
    }

    /// The document has the edits, but it has become too large to be described. They stay
    /// in the list, which the next revision is counted from, and no step waits for them.
    pub fn answered(&mut self) {
        self.answered = self.latest_rev().unwrap_or(self.answered);
        self.line.clear();
    }

    /// The edits whose answer is on its way.
    fn unanswered(&self) -> impl Iterator<Item = &SceneOp> + '_ {
        let after = self.answered;
        self.ops
            .iter()
            .filter(move |(rev, _)| *rev > after)
            .map(|(_, op)| op)
    }

    /// Whether `key` depends on an answer that is on its way. An Undo that is `on` takes
    /// back an edit on its way too, so it only waits for another step.
    fn holds(&self, key: StepKey, on: bool) -> bool {
        if on && key == StepKey::Undo {
            self.unanswered().any(is_step)
        } else {
            self.unanswered().next().is_some()
        }
    }

    /// See [`StepLine::asks`].
    pub fn asks_step(&mut self, key: StepKey, on: bool, repeats: bool) -> bool {
        let waits = self.holds(key, on);
        self.line.asks(key, on, waits, repeats)
    }

    /// The press in line that can be done now. `on`: whether there is an Undo and a Redo.
    pub fn next_step(&mut self, on: [bool; 2]) -> Option<StepKey> {
        let key = self.line.first()?;
        let on = on[key as usize];
        if self.holds(key, on) {
            return None;
        }
        self.line.next(on)
    }

    /// A step was done. If nothing left for the document, no answer will come, and the
    /// presses in line would be done at some later time.
    pub fn step_done(&mut self) {
        if self.unanswered().next().is_none() {
            self.line.clear();
        }
    }

    /// The user types something. An Undo from before is not meant for that.
    pub fn forget_steps(&mut self) {
        self.line.clear();
    }

    /// Where `target` is shown: its place `rect` and turn `deg` in the document at
    /// `base_rev`, with only edits whose target revision is strictly newer than `base_rev`.
    pub fn shown_after(
        &self,
        base_rev: u32,
        target: SceneTarget,
        rect: SceneRect,
        deg: f32,
    ) -> (SceneRect, f32) {
        self.ops.iter().filter(|(rev, _)| *rev > base_rev).fold(
            (rect, deg),
            |(rect, deg), (_, op)| match *op.deed() {
                SceneOp::Move { target: t, delta } if t == target => (
                    SceneRect::new(
                        rect.x() + delta.dx(),
                        rect.y() + delta.dy(),
                        rect.w(),
                        rect.h(),
                    )
                    .unwrap_or(rect),
                    deg,
                ),
                SceneOp::Resize { target: t, bounds } if t == target => (bounds, deg),
                SceneOp::Rotate { target: t, angle } if t == target => (rect, angle.degrees()),
                _ => (rect, deg),
            },
        )
    }

    /// How `target` looks after the edits newer than `base_rev`: `look` is how it looks
    /// at that revision.
    pub fn look_after(&self, base_rev: u32, target: SceneTarget, look: Look) -> Look {
        self.look_changes(base_rev, target)
            .fold(look, |look, change| look.with(change))
    }

    /// The new looks for `target` in the edits newer than `base_rev`.
    pub fn look_changes(
        &self,
        base_rev: u32,
        target: SceneTarget,
    ) -> impl Iterator<Item = &LookChange> + '_ {
        self.ops.iter().filter_map(move |(rev, op)| match op {
            SceneOp::Format { target: t, change } if *t == target && *rev > base_rev => {
                Some(change)
            }
            SceneOp::FormatAll { targets, change }
                if *rev > base_rev && targets.contains(&target) =>
            {
                Some(change)
            }
            _ => None,
        })
    }

    /// Where `target` is shown: its place `rect` and turn `deg` in the document, with
    /// every edit currently in `self` applied.
    pub fn shown(&self, target: SceneTarget, rect: SceneRect, deg: f32) -> (SceneRect, f32) {
        self.shown_after(0, target, rect, deg)
    }
}
