//! Shara2e7 presentation web editor, slide sorter, presenter mode, and isolated audience
//! channel (`S01-06`).

pub mod audience;
pub mod format;
pub mod names;
pub mod picture;
pub mod presenter;
pub mod slides;

use crate::scene::{
    hit_test_rotated_rect, surrounds, take_left, typed_place, unsaved_kind, DragInput, Gesture,
    LeftText, Refusal, ResizeHandle, SentEdits, SnapGuide, Steps, TextDraft, WaitingText,
};
use maktab_protocol::web::look::{Look, LookChange};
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
    /// The caret is in the notes.
    pub in_notes: bool,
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
    /// Texts the caret has left that are still on their way.
    left: Vec<LeftText>,
    /// Texts the document refused after the caret had left them. They are shown again.
    back: Vec<LeftText>,
    /// See [`Self::came_back`].
    came_back: bool,
    /// Slides that could not be loaded. A text of theirs cannot be shown.
    failed: Vec<u64>,
    /// An edit was refused while the open slide was known only as it was before the
    /// edits the deck took. What is typed waits for the slide as it is now.
    stale: bool,
    /// Revision after which edits were held back by a fault. They are not in the
    /// document, and count as unsaved until it moves on.
    lost: Option<u32>,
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
            in_notes: false,
            text_sent_rev: None,
            simplified_copy_acknowledged: false,
            worker_restarted_notice: false,
            presenter: PresenterController::default(),
            sent: SentEdits::default(),
            saved_rev: 0,
            text_discarded: false,
            left: Vec::new(),
            back: Vec::new(),
            came_back: false,
            failed: Vec::new(),
            stale: false,
            lost: None,
        }
    }
}

impl Steps for Shara2e7EditorState {
    fn sent_edits(&mut self) -> &mut SentEdits {
        &mut self.sent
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

    /// The shape a press at `point` takes, with its slide: the topmost one there. On the
    /// frame of the selection (`on_frame`), which is wider than the shape, the selected
    /// one is taken where no other is but what it lies on, such as a card, and all along its
    /// own border while its text is open. A line is taken within `reach` of it.
    pub fn target_at(&self, point: ScenePoint, reach: f32, on_frame: bool) -> Option<(u64, u64)> {
        let detail = self
            .active_slide_detail()
            .filter(|_| self.can_edit_slide_text())?;
        let own = self.selected_shape_summary().filter(|_| on_frame);
        let typing = own.filter(|sh| {
            self.shape_text.open && hit_test_rotated_rect(point, sh.bounds, sh.angle.degrees())
        });
        // Of the two, the first in the list lies behind.
        let carries_own = |hit: &u64| {
            own.is_some_and(|own| {
                let mut shapes = detail.shapes.iter();
                shapes
                    .find(|sh| sh.id == own.id || sh.id == *hit)
                    .is_some_and(|sh| {
                        sh.id != own.id
                            && sh.line.is_none()
                            && surrounds(
                                (sh.bounds, sh.angle.degrees()),
                                (own.bounds, own.angle.degrees()),
                            )
                    })
            })
        };
        let shape = typing
            .map(|sh| sh.id)
            .or_else(|| {
                slides::hit_test_slide_shape(detail, point, reach).filter(|hit| !carries_own(hit))
            })
            .or(own.map(|sh| sh.id))?;
        Some((detail.id, shape))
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

    /// The selected object is drawn as a line.
    pub fn selected_is_line(&self) -> bool {
        self.selected_shape_summary()
            .is_some_and(|sh| sh.line.is_some())
    }

    /// How the selected shape looks, when that can be changed.
    pub fn selected_look(&self) -> Option<&Look> {
        let shape = self.selected_shape_summary();
        shape
            .filter(|_| self.can_edit_slide_text())
            .and_then(|sh| sh.look.as_ref())
    }

    /// `change` for `target`, unless it looks like that already.
    pub fn format_shape(&self, target: SceneTarget, change: LookChange) -> Option<SceneOp> {
        let look = self
            .selected_look()
            .filter(|_| self.selected() == Some(target));
        let same = look.is_some_and(|look| !look.changes_with(&change));
        (self.is_editing_mode() && change.is_valid() && !same)
            .then_some(SceneOp::Format { target, change })
    }

    /// What Ctrl with `key` does to the letters of the selected shape: bold, italic and
    /// underlined.
    pub fn style_letters(&self, key: &str) -> Option<SceneOp> {
        let change = format::letter_style(&self.selected_look()?.into(), key)?;
        self.format_shape(self.selected()?, change)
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
        let base = self.expected_confirmed();
        self.sent.latest_rev().unwrap_or(base).max(base)
    }

    /// An edit left for the deck. A move, resize or turn shows at once, and so does a new
    /// look in the buttons and lists.
    pub fn sent(&mut self, op: SceneOp) {
        let next_rev = self.expected_rev().saturating_add(1);
        if let Some(place) = typed_place(&op) {
            self.text_sent_rev = Some(next_rev);
            if self.shape_place() == Some(place) {
                self.shape_text.sent_as(next_rev);
            } else if self.active_slide.map(TextPlace::Notes) == Some(place) {
                self.notes.sent_as(next_rev);
            } else if let Some(left) = self.left.iter_mut().find(|left| left.place == place) {
                left.rev = next_rev;
            }
        }
        if matches!(op, SceneOp::Format { .. }) {
            self.shape_text.end_step();
        }
        // A box on a slide can grow with its text, and text can shrink to fit.
        self.shape_text.can_look_otherwise();
        self.sent.push(next_rev, op);
        if let Some(detail) = self.active_detail.as_mut() {
            show_sent(detail, &self.sent.newest(), 0);
        }
    }

    /// The deck refused an edit, and dropped the ones sent after it.
    /// Restores the last worker-confirmed slide geometry immediately.
    pub fn refused(&mut self) {
        self.edits_refused(Vec::new(), WebErrorCode::Conflict);
    }

    /// The selected shape, whether or not it can be typed in.
    pub fn selected(&self) -> Option<SceneTarget> {
        let (slide, shape) = self.active_slide.zip(self.selected_shape)?;
        Some(SceneTarget::Shape { slide, shape })
    }

    fn shape_place(&self) -> Option<TextPlace> {
        self.selected().map(TextPlace::On)
    }

    /// Text of the selected shape and notes, as the deck holds them on the open slide.
    fn deck_text(&self) -> Option<(String, String)> {
        let detail = self.active_slide_detail()?;
        let text = self
            .selected_shape_summary()
            .map_or_else(String::new, |sh| sh.text.clone());
        Some((text, detail.notes.clone()))
    }

    /// Like [`Self::refused`], with the edits in question. Returns the ones to send
    /// again. A refused text is not lost with the selection: see [`Self::bring_back`].
    pub fn edits_refused(&mut self, ops: Vec<SceneOp>, code: WebErrorCode) -> Vec<SceneOp> {
        self.sent.clear();
        self.active_detail = self.confirmed_detail.as_ref().map(|(_, d)| d.clone());
        self.stale = self
            .confirmed_detail
            .as_ref()
            .is_some_and(|(rev, _)| *rev < self.rev());
        self.text_sent_rev = None;
        if self.deck_text().is_none() {
            // The open slide is still loading. Its texts are looked after until then.
            self.leave_texts(true);
            self.shape_text.load("");
            self.notes.load("");
        }
        let refusal = Refusal::new(ops, code);
        if let Some((text, notes)) = self.deck_text() {
            if let Some(place) = self.shape_place() {
                refusal.settle(&mut self.shape_text, place, &text);
            }
            if let Some(slide) = self.active_slide {
                refusal.settle(&mut self.notes, TextPlace::Notes(slide), &notes);
            }
        }
        refusal.sort(&mut self.left, &mut self.back);
        refusal.again
    }

    /// Go back to the slide and the shape or notes whose text was refused after they
    /// were left, with that text in the box. A slide that is not loaded shows it when
    /// its detail arrives. See [`Self::can_bring_back`].
    pub fn bring_back(&mut self) -> bool {
        if !self.can_bring_back() {
            return false;
        }
        let Some(next) = self.next_back() else {
            return false;
        };
        let slide = slide_of(self.back[next].place);
        if self.active_slide != Some(slide) {
            if !self.select_slide(slide) {
                self.back.remove(next);
                self.text_discarded = true;
                return false;
            }
            self.came_back = true;
        }
        self.show_back();
        true
    }

    /// The selection moved by itself, to a text that came back. Whoever pressed something
    /// else just before does not mean this shape or slide with the next key: until they
    /// choose one, keys and tools leave it alone.
    pub fn came_back(&self) -> bool {
        self.came_back
    }

    /// The user went on with the shape or slide whose text came back.
    pub fn chosen(&mut self) {
        self.came_back = false;
    }

    /// Put a refused text back into its box, once its slide is here.
    fn show_back(&mut self) {
        let slide = self.active_slide;
        if !self.hands_are_free() {
            return;
        }
        let Some(detail) = self.active_detail.as_ref().filter(|d| Some(d.id) == slide) else {
            return;
        };
        let here = |back: &LeftText| Some(slide_of(back.place)) == slide;
        let Some(back) = self
            .back
            .iter()
            .rposition(here)
            .map(|at| self.back.remove(at))
        else {
            return;
        };
        if let TextPlace::On(target) = back.place {
            let shape = target.semantic_id();
            let Some(now) = detail.shapes.iter().find(|sh| sh.id == shape) else {
                self.text_discarded = true;
                return;
            };
            let now = now.text.clone();
            self.select_shape(Some(shape));
            self.shape_text.put_back(back.text, &now, back.refused);
            self.came_back = true;
        } else {
            let now = detail.notes.clone();
            self.notes.put_back(back.text, &now, back.refused);
        }
    }

    /// The next text to show again: the last one whose slide can be loaded.
    fn next_back(&self) -> Option<usize> {
        self.back
            .iter()
            .rposition(|back| !self.failed.contains(&slide_of(back.place)))
    }

    /// The texts that wait to be shown again.
    pub fn waiting_texts(&self) -> Vec<WaitingText> {
        let name = |text: &LeftText| {
            let slide = slide_of(text.place);
            let slides = self.summary.as_ref().map(|deck| deck.slides.iter());
            let at = slides.and_then(|mut slides| slides.position(|s| s.id == slide));
            let number = at.map(|at| at + 1);
            WaitingText::new(text, number, self.failed.contains(&slide))
        };
        self.back.iter().map(name).collect()
    }

    /// The texts that cannot be shown, because their slides cannot be loaded.
    pub fn stuck_texts(&self) -> Vec<LeftText> {
        let mut texts = self.back.clone();
        texts.retain(|back| self.failed.contains(&slide_of(back.place)));
        texts
    }

    /// Give up the texts in `named`. One that can be shown again by now is kept, and so
    /// is one the user was not asked about.
    pub fn drop_stuck_texts(&mut self, named: &[LeftText]) {
        let failed = &self.failed;
        self.back
            .retain(|back| !(named.contains(back) && failed.contains(&slide_of(back.place))));
    }

    /// Nothing is taken from under the hands of the user: the caret is in no text, none
    /// is on its way out of its box, nothing is dragged and no show is on.
    pub fn hands_are_free(&self) -> bool {
        !self.shape_text.open
            && !self.shape_text.is_busy()
            && !self.in_notes
            && !self.notes.is_busy()
            && self.gesture.is_none()
            && !self.presenter.is_presenting()
    }

    /// A refused text waits, and can be shown now. While its slide is loaded it waits on.
    pub fn can_bring_back(&self) -> bool {
        let Some(next) = self.next_back() else {
            return false;
        };
        let open = self.active_slide == Some(slide_of(self.back[next].place));
        let loading = open && self.active_slide_detail().is_none();
        !loading && !self.stale && self.hands_are_free()
    }

    /// A refused text waits to be shown again.
    pub fn has_text_to_bring_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// The deck cannot take a text as it is.
    pub fn has_rejected_text(&self) -> bool {
        self.shape_text.is_rejected() || self.notes.is_rejected()
    }

    /// Give up a text the deck could not take. False when there is none.
    pub fn take_back_text(&mut self) -> bool {
        let any = self.has_rejected_text();
        self.shape_text.take_back();
        self.notes.take_back();
        any
    }

    /// The edits a fault held back were given up.
    pub fn edits_discarded(&mut self) {
        self.sent.clear();
        self.active_detail = self.confirmed_detail.as_ref().map(|(_, d)| d.clone());
        self.left.clear();
        self.back.clear();
        self.came_back = false;
        self.stale = false;
        self.lost = None;
        self.text_sent_rev = None;
        if let Some((text, notes)) = self.deck_text() {
            self.shape_text.load(&text);
            self.notes.load(&notes);
        }
    }

    /// The editing tools could not load.
    pub fn on_inspect_failed(&mut self, code: WebErrorCode) {
        self.inspect_failed = Some(code);
        self.sent.answered();
        self.in_notes = false;
        self.lock_text();
    }

    /// Without a text to type in, the field closes: what is typed there would go nowhere.
    fn lock_text(&mut self) {
        if self.text_target().is_none() {
            self.shape_text.lock();
        }
    }

    /// Keep the texts that are still on their way before other ones are shown.
    fn leave_texts(&mut self, notes: bool) {
        let rev = self.expected_confirmed();
        if let Some(place) = self.shape_place() {
            self.left.extend(self.shape_text.leave(place, rev));
        }
        if let Some(slide) = self.active_slide.filter(|_| notes) {
            self.left
                .extend(self.notes.leave(TextPlace::Notes(slide), rev));
        }
    }

    /// Latest revision the deck is known to be at.
    fn expected_confirmed(&self) -> u32 {
        self.confirmed_detail
            .as_ref()
            .map_or(self.rev(), |(rev, _)| self.rev().max(*rev))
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
            self.shape_text.is_unsaved() || self.notes.is_unsaved() || !self.back.is_empty();
        let sent = !self.sent.is_empty() || self.lost.is_some();
        unsaved_kind(typed, sent, edited)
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
        self.sent.is_empty()
            && !self.stale
            && (self.shape_text.is_waiting() || self.notes.is_waiting())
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
        if let Some((text, notes)) = self.deck_text() {
            self.shape_text.refused(&text);
            self.notes.refused(&notes);
        }
    }

    pub fn on_summary(&mut self, summary: DeckSummary) {
        self.sent.confirmed(summary.rev);
        self.left.retain(|text| text.rev > summary.rev);
        self.lost = self.lost.filter(|rev| summary.rev <= *rev);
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
            self.came_back = false;
            self.stale = false;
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
        self.failed
            .retain(|id| summary.slides.iter().any(|s| s.id == *id));
        self.inspect_failed = None;
        self.presenter.on_revision(summary.rev);
        self.summary = Some(summary);
        self.lock_text();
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
        self.stale = false;
        self.failed.retain(|id| *id != detail.id);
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
            if slide_changed && !self.notes.is_on_its_way() {
                match take_left(&mut self.left, TextPlace::Notes(detail.id)) {
                    Some(left) => self.notes.resume(left),
                    None => self.notes.load(&detail.notes),
                }
            }
            self.notes.sync(&detail.notes, rev);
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
        self.show_back();
        self.lock_text();
    }

    /// The detail of `slide` did not arrive. A late answer for a slide that is no
    /// longer open changes nothing. Returns true when the open slide is now read-only.
    pub fn on_slide_detail_failed(&mut self, slide: u64, code: WebErrorCode) -> bool {
        let open = self.active_slide == Some(slide);
        if open {
            self.stale = false;
            if !self.failed.contains(&slide) {
                self.failed.push(slide);
            }
        }
        let applies = code == WebErrorCode::Limit && open;
        if applies {
            self.detail_limit_exceeded = true;
            // The notes are turned off, and a browser may not say that the caret left.
            self.in_notes = false;
            self.lock_text();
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
        self.came_back = false;
        if self.active_slide == Some(slide_id) {
            return true;
        }
        self.leave_texts(true);
        self.text_discarded |= !self.can_edit_slide_text()
            && (self.shape_text.is_unsaved() || self.notes.is_unsaved());
        self.active_slide = Some(slide_id);
        self.selected_shape = None;
        self.gesture = None;
        self.active_guides.clear();
        self.detail_limit_exceeded = false;
        self.shape_text.load("");
        let shown = self.active_detail.as_ref().filter(|d| d.id == slide_id);
        match take_left(&mut self.left, TextPlace::Notes(slide_id)) {
            Some(left) => self.notes.resume(left),
            None => self.notes.load(shown.map_or("", |d| d.notes.as_str())),
        }
        true
    }

    /// Select a shape. Its text box is loaded only when the selection changes, so
    /// taking hold of the shape being edited keeps the text being typed.
    pub fn select_shape(&mut self, shape_id: Option<u64>) {
        self.came_back = false;
        self.gesture = None;
        self.active_guides.clear();
        if self.selected_shape == shape_id {
            return;
        }
        self.leave_texts(false);
        self.text_discarded |= !self.can_edit_slide_text() && self.shape_text.is_unsaved();
        self.selected_shape = shape_id;
        let left = self
            .shape_place()
            .and_then(|place| take_left(&mut self.left, place));
        if let Some(left) = left {
            return self.shape_text.resume(left);
        }
        let text = self
            .selected_shape_summary()
            .map_or_else(String::new, |sh| sh.text.clone());
        self.shape_text.load(&text);
        let back = self
            .shape_place()
            .and_then(|place| take_left(&mut self.back, place));
        if let Some(back) = back {
            self.shape_text.put_back(back.text, &text, back.refused);
        }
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
        let shape = self.active_slide_detail().and_then(|d| {
            d.shapes
                .iter()
                .find(|sh| gesture.target.semantic_id() == sh.id)
        });
        let rev = if shape.is_some_and(|sh| gesture.finds(sh.bounds, sh.angle.degrees())) {
            gesture.base_rev
        } else {
            self.expected_rev()
        };
        gesture.finish(rev)
    }

    /// Handle worker crash/restart: drop transient ghosts, preserve pending drafts,
    /// and if presenting, blank audience + pause timer + require explicit Resume.
    /// `held`: the edits on their way are kept aside as drafts and not applied. Else they
    /// are sent again by themselves.
    pub fn on_worker_restarted(&mut self, now_ms: u64, held: bool) -> bool {
        if held {
            self.lost = Some(self.expected_confirmed());
            self.sent.clear();
            self.active_detail = self.confirmed_detail.as_ref().map(|(_, d)| d.clone());
        }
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

/// The slide `place` is on. No slide has the number of a place in a diagram.
fn slide_of(place: TextPlace) -> u64 {
    match place {
        TextPlace::On(SceneTarget::Shape { slide, .. }) | TextPlace::Notes(slide) => slide,
        TextPlace::On(_) => 0,
    }
}

/// Show the moves, resizes, turns and looks still on their way on the slide that have not yet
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
        if let Some(look) = shape.look.take() {
            shape.look = Some(sent.look_after(base_rev, target, look));
        }
    }
}
