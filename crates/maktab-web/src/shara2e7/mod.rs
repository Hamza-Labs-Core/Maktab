//! Shara2e7 presentation web editor, slide sorter, presenter mode, and isolated audience
//! channel (`S01-06`).

pub mod audience;
pub mod presenter;
pub mod slides;

use crate::scene::{
    unsaved_kind, DragInput, Gesture, ResizeHandle, SentEdits, SnapGuide, TextDraft,
};
use maktab_protocol::web::scene::{
    DeckSummary, PresentState, SceneAngle, SceneOp, ScenePoint, SceneRect, SceneTarget,
    SlideDetail, SlideShapeSummary, SlideSummary, TextPlace,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use presenter::PresenterController;

/// Main-thread state for the Shara2e7 presentation editor and presenter session.
#[derive(Clone, Debug)]
pub struct Shara2e7EditorState {
    pub summary: Option<DeckSummary>,
    pub active_slide: Option<u64>,
    /// Full untruncated notes & shapes fetched on demand for `active_slide` (or current presented slide).
    pub active_detail: Option<SlideDetail>,
    /// Last worker-confirmed slide detail and its revision, without optimistic `sent` geometry applied.
    confirmed_detail: Option<(u32, SlideDetail)>,
    /// True when the active slide's full detail failed to load due to size cap; blocks writing back clipped text.
    pub detail_limit_exceeded: bool,
    /// Why the editing tools could not load for this document, if they could not.
    pub inspect_failed: Option<WebErrorCode>,
    pub selected_shape: Option<u64>,
    pub gesture: Option<Gesture>,
    pub active_guides: Vec<SnapGuide>,
    pub snap_grid: f32,
    pub shape_text: TextDraft,
    pub notes: TextDraft,
    /// Text edits on their way: the revision that has all of them.
    text_sent_rev: Option<u32>,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
    pub presenter: PresenterController,
    /// Edits on their way, already shown.
    sent: SentEdits,
    /// Revision last saved as a presentation.
    pub saved_rev: u32,
    /// Text typed for a shape or slide that an edit, such as Undo, removed.
    pub text_discarded: bool,
}

impl Default for Shara2e7EditorState {
    fn default() -> Self {
        Self {
            summary: None,
            active_slide: None,
            active_detail: None,
            confirmed_detail: None,
            detail_limit_exceeded: false,
            inspect_failed: None,
            selected_shape: None,
            gesture: None,
            active_guides: Vec::new(),
            snap_grid: 10.0,
            shape_text: TextDraft::default(),
            notes: TextDraft::default(),
            text_sent_rev: None,
            simplified_copy_acknowledged: false,
            worker_restarted_notice: false,
            presenter: PresenterController::default(),
            sent: SentEdits::default(),
            saved_rev: 0,
            text_discarded: false,
        }
    }
}

impl Shara2e7EditorState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn active_slide_summary(&self) -> Option<&SlideSummary> {
        let sum = self.summary.as_ref()?;
        if let Some(id) = self.active_slide {
            if let Some(found) = sum.slides.iter().find(|s| s.id == id) {
                return Some(found);
            }
        }
        sum.slides.first()
    }

    pub fn active_slide_detail(&self) -> Option<&SlideDetail> {
        let target_id = if self.presenter.is_presenting() {
            self.presenter.current_slide_id().or(self.active_slide)?
        } else {
            self.active_slide?
        };
        self.active_detail.as_ref().filter(|d| d.id == target_id)
    }

    pub fn selected_shape_summary(&self) -> Option<&SlideShapeSummary> {
        let sid = self.selected_shape?;
        self.active_slide_detail()?
            .shapes
            .iter()
            .find(|sh| sh.id == sid)
    }

    /// True only when full untruncated slide detail for `active_slide` is loaded and safe to edit.
    pub fn can_edit_slide_text(&self) -> bool {
        self.is_editing_mode()
            && !self.detail_limit_exceeded
            && self.active_slide_detail().is_some()
    }

    /// True when the selected shape holds text that can be typed into.
    pub fn can_edit_shape_text(&self) -> bool {
        self.can_edit_slide_text() && self.selected_shape_summary().is_some_and(|sh| sh.editable)
    }

    /// True when the slide has more shapes than the list and the handles cover.
    pub fn has_unlisted_shapes(&self) -> bool {
        let listed = self.active_slide_detail().map(|d| d.shapes.len() as u32);
        self.is_editing_mode()
            && listed.is_some_and(|n| {
                self.active_slide_summary()
                    .is_some_and(|s| s.shape_count > n)
            })
    }

    fn rev(&self) -> u32 {
        self.summary.as_ref().map_or(0, |s| s.rev)
    }

    /// Revision the deck will have once every edit on its way has arrived.
    pub fn expected_rev(&self) -> u32 {
        let base = self
            .confirmed_detail
            .as_ref()
            .map_or(self.rev(), |(rev, _)| self.rev().max(*rev));
        self.sent.latest_rev().unwrap_or(base).max(base)
    }

    /// An edit left for the deck. A move, resize or turn shows at once.
    pub fn sent(&mut self, op: SceneOp) {
        let next_rev = self.expected_rev().saturating_add(1);
        self.sent.push(next_rev, op);
        if let Some(detail) = self.active_detail.as_mut() {
            show_sent(detail, &self.sent.newest(), 0);
        }
    }

    /// The deck refused an edit, and dropped the ones sent after it.
    /// Restores the last worker-confirmed slide geometry immediately.
    pub fn refused(&mut self) {
        self.sent.clear();
        self.active_detail = self.confirmed_detail.as_ref().map(|(_, d)| d.clone());
        self.text_edits_refused();
    }

    /// Edits or typing not yet saved as a presentation.
    pub fn has_unsaved_work(&self) -> bool {
        !self.unsaved().is_empty()
    }

    /// What is not saved: an `edit`, one `sent` and not confirmed, or `typed` text.
    pub fn unsaved(&self) -> &'static str {
        let edited = self
            .summary
            .as_ref()
            .is_some_and(|s| s.editing && s.dirty && s.rev != self.saved_rev);
        let typed =
            self.can_edit_slide_text() && (self.shape_text.is_unsaved() || self.notes.is_unsaved());
        unsaved_kind(typed, !self.sent.is_empty(), edited)
    }

    /// The selected shape, when its text can be typed into.
    pub fn text_target(&self) -> Option<SceneTarget> {
        let slide = self.active_slide?;
        let shape = self.selected_shape.filter(|_| self.can_edit_shape_text())?;
        Some(SceneTarget::Shape { slide, shape })
    }

    /// Something typed is waiting and no edit is on its way: send it now. One edit at a
    /// time, so that fast typing is sent in as many edits as the deck can take.
    pub fn text_is_due(&self) -> bool {
        self.sent.is_empty() && (self.shape_text.is_waiting() || self.notes.is_waiting())
    }

    /// A typed text is longer than a deck can hold.
    pub fn hold_long_text(&mut self) -> bool {
        let shape = self
            .text_target()
            .is_some_and(|target| self.shape_text.hold_if_long(TextPlace::On(target)));
        let notes = self
            .active_slide
            .is_some_and(|slide| self.notes.hold_if_long(TextPlace::Notes(slide)));
        shape || notes
    }

    /// Take every text typed but not yet in the document, as edits to send.
    pub fn take_text_edits(&mut self) -> Vec<SceneOp> {
        let mut ops = Vec::new();
        let Some(slide) = self.active_slide.filter(|_| self.can_edit_slide_text()) else {
            return ops;
        };
        let rev = self.expected_rev();
        if let Some(target) = self.text_target() {
            ops.extend(self.shape_text.commit(TextPlace::On(target), rev + 1));
        }
        let rev_notes = rev + 1 + ops.len() as u32;
        ops.extend(self.notes.commit(TextPlace::Notes(slide), rev_notes));
        if !ops.is_empty() {
            self.text_sent_rev = Some(rev + ops.len() as u32);
        }
        ops
    }

    /// The text edits were refused. The boxes keep what was typed, still unsaved.
    pub fn text_edits_refused(&mut self) {
        self.text_sent_rev = None;
        if let Some((text, notes)) = self.active_slide_detail().map(|detail| {
            let text = self
                .selected_shape_summary()
                .map_or_else(String::new, |sh| sh.text.clone());
            (text, detail.notes.clone())
        }) {
            self.shape_text.refused(&text);
            self.notes.refused(&notes);
        }
    }

    pub fn on_summary(&mut self, summary: DeckSummary) {
        self.sent.confirmed(summary.rev);
        let active_still_exists = self
            .active_slide
            .is_some_and(|id| summary.slides.iter().any(|s| s.id == id));
        if !active_still_exists {
            self.text_discarded |= self.shape_text.is_unsaved() || self.notes.is_unsaved();
            self.active_slide = summary.slides.first().map(|s| s.id);
            self.active_detail = None;
            self.confirmed_detail = None;
            self.detail_limit_exceeded = false;
            self.selected_shape = None;
            self.gesture = None;
            self.active_guides.clear();
            self.notes.load("");
            self.shape_text.load("");
        }
        if let Some(sent) = self.text_sent_rev {
            if summary.rev >= sent {
                self.text_sent_rev = None;
            }
        }
        self.inspect_failed = None;
        self.presenter.on_revision(summary.rev);
        self.summary = Some(summary);
    }

    /// Apply full untruncated per-slide detail received from the worker at `detail_rev`.
    /// Ignores stale replies for slides that are no longer active/presented or from an
    /// older revision than the latest confirmed deck summary or slide detail.
    pub fn on_slide_detail(&mut self, detail: SlideDetail, detail_rev: u32) {
        let expected_id = if self.presenter.is_presenting() {
            self.presenter.current_slide_id().or(self.active_slide)
        } else {
            self.active_slide
        };
        if expected_id != Some(detail.id) {
            return;
        }
        if detail_rev < self.rev() {
            return;
        }
        if self
            .confirmed_detail
            .as_ref()
            .is_some_and(|(rev, d)| d.id == detail.id && detail_rev < *rev)
        {
            return;
        }
        self.confirmed_detail = Some((detail_rev, detail.clone()));
        let mut detail = detail;
        show_sent(&mut detail, &self.sent, detail_rev);
        self.detail_limit_exceeded = false;
        let slide_changed = self.active_detail.as_ref().map(|d| d.id) != Some(detail.id);
        let target_is_editor_slide = self.active_slide == Some(detail.id);
        if target_is_editor_slide {
            let rev = self.rev().max(detail_rev);
            let kept = self
                .selected_shape
                .filter(|id| !slide_changed && detail.shapes.iter().any(|sh| sh.id == *id));
            let selected = kept;
            if selected != self.selected_shape {
                // The shape being typed in is gone from this slide.
                self.text_discarded |=
                    !slide_changed && self.selected_shape.is_some() && self.shape_text.is_unsaved();
                self.gesture = None;
                self.active_guides.clear();
            }
            self.selected_shape = selected;
            if slide_changed {
                self.notes.load(&detail.notes);
            } else {
                self.notes.sync(&detail.notes, rev);
            }
            let text = detail
                .shapes
                .iter()
                .find(|sh| Some(sh.id) == selected)
                .map_or("", |sh| sh.text.as_str());
            if kept.is_some() {
                self.shape_text.sync(text, rev);
            } else {
                self.shape_text.load(text);
            }
        }
        self.active_detail = Some(detail);
    }

    /// The detail of `slide` did not arrive. A late answer for a slide that is no
    /// longer open changes nothing. Returns true when the open slide is now read-only.
    pub fn on_slide_detail_failed(&mut self, slide: u64, code: WebErrorCode) -> bool {
        let applies = code == WebErrorCode::Limit && self.active_slide == Some(slide);
        if applies {
            self.detail_limit_exceeded = true;
        }
        applies
    }

    pub fn select_slide(&mut self, slide_id: u64) -> bool {
        let Some(sum) = self.summary.as_ref() else {
            return false;
        };
        if sum.slides.iter().all(|s| s.id != slide_id) {
            return false;
        }
        if self.active_slide == Some(slide_id) {
            return true;
        }
        self.active_slide = Some(slide_id);
        self.selected_shape = None;
        self.gesture = None;
        self.active_guides.clear();
        self.detail_limit_exceeded = false;
        let shown = self.active_detail.as_ref().filter(|d| d.id == slide_id);
        self.selected_shape = None;
        self.shape_text.load("");
        self.notes.load(shown.map_or("", |d| d.notes.as_str()));
        true
    }

    /// Select a shape. Its text box is loaded only when the selection changes, so
    /// taking hold of the shape being edited keeps the text being typed.
    pub fn select_shape(&mut self, shape_id: Option<u64>) {
        self.gesture = None;
        self.active_guides.clear();
        if self.selected_shape == shape_id {
            return;
        }
        self.selected_shape = shape_id;
        let text = self
            .selected_shape_summary()
            .map_or_else(String::new, |sh| sh.text.clone());
        self.shape_text.load(&text);
    }

    pub fn is_editing_mode(&self) -> bool {
        self.inspect_failed.is_none()
            && self.summary.as_ref().is_some_and(|s| s.editing)
            && !self.presenter.is_editing_locked()
    }

    pub fn is_flattened(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.flattened)
    }

    pub fn is_truncated(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.truncated)
    }

    pub fn needs_separate_copy_warning(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|s| s.flattened || s.simplified_conversion)
    }

    /// Flattened, simplified (ODP), or truncated decks can NEVER silently overwrite originals.
    pub fn can_overwrite_original(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| {
            s.editing
                && !s.flattened
                && !s.simplified_conversion
                && !s.truncated
                && s.format == LocalFormat::Pptx
        })
    }

    pub fn begin_drag(
        &mut self,
        slide_id: u64,
        shape_id: u64,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.is_editing_mode() {
            return Err(WebErrorCode::Permission);
        }
        let rev = self.expected_rev();
        self.select_shape(Some(shape_id));
        let target = SceneTarget::Shape {
            slide: slide_id,
            shape: shape_id,
        };
        let gesture = if let Some(bounds) = self
            .active_slide_detail()
            .and_then(|d| d.shapes.iter().find(|sh| sh.id == shape_id))
            .map(|sh| sh.bounds)
        {
            Gesture::begin_move(target, bounds, start_page, rev, pointer_id)
        } else {
            Gesture::begin(target, start_page, rev, pointer_id)
        };
        self.gesture = Some(gesture);
        Ok(())
    }

    pub fn begin_resize(
        &mut self,
        slide_id: u64,
        shape_id: u64,
        handle: ResizeHandle,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.is_editing_mode() {
            return Err(WebErrorCode::Permission);
        }
        let shape = self
            .active_slide_detail()
            .and_then(|d| d.shapes.iter().find(|sh| sh.id == shape_id))
            .map(|sh| (sh.bounds, sh.angle.degrees()))
            .ok_or(WebErrorCode::Conflict)?;
        let rev = self.expected_rev();
        self.select_shape(Some(shape_id));
        self.gesture = Some(Gesture::begin_resize(
            SceneTarget::Shape {
                slide: slide_id,
                shape: shape_id,
            },
            shape,
            handle,
            start_page,
            rev,
            pointer_id,
        ));
        Ok(())
    }

    pub fn begin_rotate(
        &mut self,
        slide_id: u64,
        shape_id: u64,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.is_editing_mode() {
            return Err(WebErrorCode::Permission);
        }
        let sh = self
            .active_slide_detail()
            .and_then(|d| d.shapes.iter().find(|s| s.id == shape_id))
            .ok_or(WebErrorCode::Conflict)?;
        let center = ScenePoint::new(
            sh.bounds.x() + sh.bounds.w() * 0.5,
            sh.bounds.y() + sh.bounds.h() * 0.5,
        )?;
        let initial_deg = sh.angle.degrees();
        let rev = self.expected_rev();
        self.select_shape(Some(shape_id));
        self.gesture = Some(Gesture::begin_rotate(
            SceneTarget::Shape {
                slide: slide_id,
                shape: shape_id,
            },
            center,
            initial_deg,
            start_page,
            rev,
            pointer_id,
        ));
        Ok(())
    }

    pub fn update_drag(
        &mut self,
        latest_page: ScenePoint,
        input: DragInput,
    ) -> Result<(), WebErrorCode> {
        let others: Vec<SceneRect> = self
            .active_slide_detail()
            .map(|d| {
                d.shapes
                    .iter()
                    .filter(|sh| Some(sh.id) != self.selected_shape)
                    .map(|sh| sh.bounds)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(gesture) = self.gesture.as_mut() {
            self.active_guides = gesture.drag(latest_page, input, &others)?;
        }
        Ok(())
    }

    pub fn cancel_drag(&mut self) {
        self.gesture = None;
        self.active_guides.clear();
    }

    pub fn finish_drag(&mut self) -> Result<Option<SceneOp>, WebErrorCode> {
        self.active_guides.clear();
        let Some(gesture) = self.gesture.take() else {
            return Ok(None);
        };
        let rev = self.expected_rev();
        gesture.finish(rev)
    }

    /// Handle worker crash/restart: drop transient ghosts, preserve pending drafts,
    /// and if presenting, blank audience + pause timer + require explicit Resume.
    pub fn on_worker_restarted(&mut self, now_ms: u64) -> bool {
        // Edits on their way are kept aside as drafts, not applied.
        self.sent.clear();
        self.active_detail = self.confirmed_detail.as_ref().map(|(_, d)| d.clone());
        self.gesture = None;
        self.active_guides.clear();
        self.worker_restarted_notice = true;
        if matches!(
            self.presenter.state(),
            PresentState::Starting | PresentState::Live | PresentState::Paused
        ) {
            self.presenter.on_worker_fault(now_ms);
            true
        } else {
            false
        }
    }
}

/// Show the moves, resizes and turns still on their way on the slide that have not yet
/// been included in `base_rev`.
fn show_sent(detail: &mut SlideDetail, sent: &SentEdits, base_rev: u32) {
    if sent.is_empty() {
        return;
    }
    for shape in &mut detail.shapes {
        let target = SceneTarget::Shape {
            slide: detail.id,
            shape: shape.id,
        };
        let (bounds, deg) = sent.shown_after(base_rev, target, shape.bounds, shape.angle.degrees());
        shape.bounds = bounds;
        if let Ok(angle) = SceneAngle::new(deg) {
            shape.angle = angle;
        }
    }
}
