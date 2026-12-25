//! Rosoom diagram web editor state, outline, and connector tools (`S01-06`).

pub mod line;
pub mod outline;
pub mod tools;

use crate::rosoom::tools::{hit_test_page_edge, hit_test_page_node};
use crate::scene::{
    hit_test_rotated_rect, surrounds, take_left, typed_place, unsaved_kind, DragInput, Gesture,
    GestureKind, LeftText, Refusal, ResizeHandle, SceneTransform, SentEdits, SnapGuide, Steps,
    TextDraft, WaitingText,
};
use crate::shara2e7::format::{is_arabic, letter_style, letters_for, ObjectLook};
use maktab_protocol::web::look::LookChange;
use maktab_protocol::web::scene::{
    DiagramNodeSummary, DiagramPageSummary, DiagramSummary, PortRef, SceneAngle, SceneOp,
    ScenePoint, SceneRect, SceneTarget, SceneTrial, TextPlace, MAX_FORMAT_TARGETS,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};

/// Main-thread state for the Rosoom diagram editor.
#[derive(Clone, Debug)]
pub struct RosoomEditorState {
    pub summary: Option<DiagramSummary>,
    /// Last worker-confirmed summary without optimistic `sent` geometry applied.
    confirmed_summary: Option<DiagramSummary>,
    pub active_page: u32,
    /// The object whose text can be typed. Of several, the one that was selected last.
    pub selected: Option<SceneTarget>,
    /// What is selected besides it, on the same page.
    also: Vec<SceneTarget>,
    /// Each press takes one more object to the selection, or out of it. A finger has no
    /// Shift key.
    pub several: bool,
    pub transform: SceneTransform,
    pub gesture: Option<Gesture>,
    pub active_guides: Vec<SnapGuide>,
    pub connect_from: Option<PortRef>,
    pub snap_grid: f32,
    pub label: TextDraft,
    /// Label edits on their way: the revision that has them.
    text_sent_rev: Option<u32>,
    /// Diagram page switch waiting for an in-flight label edit to be confirmed.
    pending_page: Option<u32>,
    /// Why the editing tools could not load for this document, if they could not.
    pub inspect_failed: Option<WebErrorCode>,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
    /// Edits on their way, already shown.
    sent: SentEdits,
    /// Revision last saved in the diagram's own format.
    pub saved_rev: u32,
    /// The page is to be fitted to the canvas once its size is known.
    pub fit_pending: bool,
    /// Text typed for a node or connector that an edit, such as Undo, removed.
    pub text_discarded: bool,
    /// Texts the caret has left that are still on their way.
    left: Vec<LeftText>,
    /// Texts the document refused after the caret had left them. They are shown again.
    back: Vec<LeftText>,
    /// See [`Self::came_back`].
    came_back: bool,
    /// The handles of the selected connector.
    line: line::LineState,
    /// Revision after which edits were held back by a fault. They are not in the
    /// document, and count as unsaved until it moves on.
    lost: Option<u32>,
}

impl Default for RosoomEditorState {
    fn default() -> Self {
        Self {
            summary: None,
            confirmed_summary: None,
            active_page: 0,
            selected: None,
            also: Vec::new(),
            several: false,
            transform: SceneTransform::default(),
            gesture: None,
            active_guides: Vec::new(),
            connect_from: None,
            snap_grid: 10.0,
            label: TextDraft::default(),
            text_sent_rev: None,
            pending_page: None,
            inspect_failed: None,
            simplified_copy_acknowledged: false,
            worker_restarted_notice: false,
            sent: SentEdits::default(),
            saved_rev: 0,
            fit_pending: false,
            text_discarded: false,
            left: Vec::new(),
            back: Vec::new(),
            came_back: false,
            line: line::LineState::default(),
            lost: None,
        }
    }
}

impl Steps for RosoomEditorState {
    fn sent_edits(&mut self) -> &mut SentEdits {
        &mut self.sent
    }
}

impl RosoomEditorState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// What a press at `point` takes: the topmost node there, else a connector within
    /// `reach`. On the frame of the selection (`on_frame`), which is wider than the node,
    /// the selected node is taken where nothing else is but what it lies on, such as a
    /// card, and all along its own border while its text is open.
    pub fn target_at(&self, point: ScenePoint, reach: f32, on_frame: bool) -> Option<SceneTarget> {
        let list = self.active_page_summary().filter(|_| self.can_edit())?;
        let page = list.index;
        let own = self.selected_node().filter(|_| on_frame);
        if self.label.open
            && own.is_some_and(|n| hit_test_rotated_rect(point, n.bounds, n.angle.degrees()))
        {
            return self.selected;
        }
        // The line that has handles is taken hold of over the shapes below it too.
        if self.line_is_at(point) {
            return self.selected;
        }
        // Of the two, the first in the list lies behind.
        let carries_own = |hit: &u64| {
            own.is_some_and(|own| {
                let mut nodes = list.nodes.iter();
                nodes
                    .find(|n| n.id == own.id || n.id == *hit)
                    .is_some_and(|n| {
                        n.id != own.id
                            && surrounds(
                                (n.bounds, n.angle.degrees()),
                                (own.bounds, own.angle.degrees()),
                            )
                    })
            })
        };
        hit_test_page_node(list, point)
            .filter(|hit| !carries_own(hit))
            .map(|node| SceneTarget::Node { page, node })
            .or_else(|| {
                hit_test_page_edge(list, point, reach).map(|edge| SceneTarget::Edge { page, edge })
            })
            .or(self.selected.filter(|_| own.is_some()))
    }

    pub fn active_page_summary(&self) -> Option<&DiagramPageSummary> {
        let sum = self.summary.as_ref()?;
        sum.pages
            .iter()
            .find(|p| p.index == self.active_page)
            .or_else(|| sum.pages.first())
    }

    pub fn selected_node(&self) -> Option<&DiagramNodeSummary> {
        let SceneTarget::Node { page, node } = self.selected? else {
            return None;
        };
        self.summary
            .as_ref()?
            .pages
            .iter()
            .find(|p| p.index == page)?
            .nodes
            .iter()
            .find(|n| n.id == node)
    }

    fn rev(&self) -> u32 {
        self.summary.as_ref().map_or(0, |s| s.rev)
    }

    /// Revision the document will have once every edit on its way has arrived.
    pub fn expected_rev(&self) -> u32 {
        self.sent.latest_rev().unwrap_or(self.rev()).max(self.rev())
    }

    /// How the selected object looks, with the kind of a node.
    pub fn selected_look(&self) -> Option<ObjectLook> {
        look_of(self.summary.as_ref()?, self.selected?)
    }

    /// Everything that is selected.
    pub fn all_selected(&self) -> Vec<SceneTarget> {
        self.also.iter().copied().chain(self.selected).collect()
    }

    pub fn is_selected(&self, target: SceneTarget) -> bool {
        self.selected == Some(target) || self.also.contains(&target)
    }

    /// More than one object is selected.
    pub fn has_several(&self) -> bool {
        !self.also.is_empty()
    }

    /// How everything that is selected looks.
    pub fn looks(&self) -> Vec<ObjectLook> {
        let targets = self.also.iter().copied().chain(self.selected);
        self.summary.as_ref().map_or_else(Vec::new, |summary| {
            targets.filter_map(|t| look_of(summary, t)).collect()
        })
    }

    /// Some of what is selected has Arabic letters.
    pub fn has_arabic_label(&self) -> bool {
        let all = self.all_selected();
        self.summary.as_ref().is_some_and(|summary| {
            all.iter()
                .filter_map(|target| label_of(summary, *target))
                .any(is_arabic)
        })
    }

    /// `change` for `target`, unless it looks like that already or cannot.
    pub fn format_object(&self, target: SceneTarget, change: LookChange) -> Option<SceneOp> {
        self.format_objects(&[target], change)
    }

    /// `change` for those of `targets` that can have it and do not look like that already.
    pub fn format_objects(&self, targets: &[SceneTarget], change: LookChange) -> Option<SceneOp> {
        let summary = self.summary.as_ref()?;
        if !self.can_edit() || !change.is_valid() {
            return None;
        }
        let fresh = |target: &SceneTarget| {
            look_of(summary, *target)
                .is_some_and(|(kind, look)| look.takes(kind, &change) && look.with(&change) != look)
        };
        let targets: Vec<_> = targets.iter().copied().filter(fresh).collect();
        match targets[..] {
            [] => None,
            [target] => Some(SceneOp::Format { target, change }),
            _ => Some(SceneOp::FormatAll { targets, change }),
        }
    }

    /// What Ctrl with `key` does to the letters of what is selected: bold, italic and
    /// underlined.
    pub fn style_letters(&self, key: &str) -> Option<SceneOp> {
        let letters = letters_for(&self.looks(), &LookChange::Bold(true))?;
        self.format_objects(&self.all_selected(), letter_style(&letters, key)?)
    }

    /// An edit left for the document. A move, resize or turn shows at once, and so does a
    /// new look in the buttons and fields.
    pub fn sent(&mut self, op: SceneOp) {
        let next_rev = self.expected_rev().saturating_add(1);
        if let Some(place) = typed_place(&op) {
            self.text_sent_rev = Some(next_rev);
            if self.selected.map(TextPlace::On) == Some(place) {
                self.label.sent_as(next_rev);
            } else if let Some(left) = self.left.iter_mut().find(|left| left.place == place) {
                left.rev = next_rev;
            }
        }
        if matches!(op, SceneOp::Format { .. } | SceneOp::FormatAll { .. }) {
            self.label.end_step();
        }
        self.sent.push(next_rev, op);
        if let Some(summary) = self.summary.as_mut() {
            show_sent(summary, &self.sent.newest());
        }
    }

    /// The document refused an edit, and dropped the ones sent after it.
    /// Restores the last worker-confirmed geometry immediately.
    pub fn refused(&mut self) {
        self.edits_refused(Vec::new(), WebErrorCode::Conflict);
    }

    /// Like [`Self::refused`], with the edits in question. Returns the ones to send
    /// again. A refused label is not lost with the selection: see [`Self::bring_back`].
    pub fn edits_refused(&mut self, ops: Vec<SceneOp>, code: WebErrorCode) -> Vec<SceneOp> {
        self.sent.clear();
        self.line_stays();
        self.summary = self.confirmed_summary.clone();
        self.text_sent_rev = None;
        self.pending_page = None;
        let refusal = Refusal::new(ops, code);
        if let Some(target) = self.selected {
            let now = self
                .summary
                .as_ref()
                .and_then(|s| label_of(s, target))
                .unwrap_or_default();
            refusal.settle(&mut self.label, TextPlace::On(target), now);
        }
        refusal.sort(&mut self.left, &mut self.back);
        refusal.again
    }

    /// Select the node or connector whose label was refused after it was left, with
    /// that label in the box. See [`Self::can_bring_back`].
    pub fn bring_back(&mut self) -> bool {
        if !self.can_bring_back() {
            return false;
        }
        let Some(back) = self.back.pop() else {
            return false;
        };
        let now = match back.place {
            TextPlace::On(target) => self
                .summary
                .as_ref()
                .and_then(|s| label_of(s, target))
                .map(|now| (target, now.to_owned())),
            TextPlace::Notes(_) => None,
        };
        let Some((target, now)) = now else {
            self.text_discarded = true;
            return false;
        };
        if let SceneTarget::Node { page, .. } | SceneTarget::Edge { page, .. } = target {
            self.show_page(page);
        }
        self.select(Some(target));
        self.label.put_back(back.text, &now, back.refused);
        self.came_back = true;
        true
    }

    /// The selection moved by itself, to a text that came back. Whoever pressed something
    /// else just before does not mean this item with the next key: until they choose one,
    /// keys and tools leave it alone.
    pub fn came_back(&self) -> bool {
        self.came_back
    }

    /// The user went on with the item whose text came back.
    pub fn chosen(&mut self) {
        self.came_back = false;
    }

    /// Nothing is taken from under the hands of the user: the caret is in no label, none
    /// is on its way out of the box, and nothing is dragged.
    pub fn hands_are_free(&self) -> bool {
        !self.label.open && !self.label.is_busy() && self.gesture.is_none()
    }

    /// A refused label waits, and can be shown now.
    pub fn can_bring_back(&self) -> bool {
        !self.back.is_empty() && self.hands_are_free()
    }

    /// The labels that wait to be shown again.
    pub fn waiting_texts(&self) -> Vec<WaitingText> {
        let name = |text| WaitingText::new(text, None, false);
        self.back.iter().map(name).collect()
    }

    /// A refused label waits to be shown again.
    pub fn has_text_to_bring_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// The document cannot take the label as it is.
    pub fn has_rejected_text(&self) -> bool {
        self.label.is_rejected()
    }

    /// Give up a label the document could not take. False when there is none.
    pub fn take_back_text(&mut self) -> bool {
        let any = self.label.is_rejected();
        self.label.take_back();
        any
    }

    /// The edits a fault held back were given up.
    pub fn edits_discarded(&mut self) {
        self.sent.clear();
        self.line_stays();
        self.summary = self.confirmed_summary.clone();
        self.left.clear();
        self.back.clear();
        self.came_back = false;
        self.lost = None;
        self.text_sent_rev = None;
        let text = self
            .selected
            .and_then(|t| label_of(self.summary.as_ref()?, t))
            .unwrap_or_default();
        self.label.load(text);
    }

    /// The editing tools could not load.
    pub fn on_inspect_failed(&mut self, code: WebErrorCode) {
        self.inspect_failed = Some(code);
        self.sent.answered();
        self.lock_text();
    }

    /// Without a text to type in, the field closes: what is typed there would go nowhere.
    fn lock_text(&mut self) {
        if self.label_target().is_none() {
            self.label.lock();
        }
    }

    /// Edits or typing not yet saved in the diagram's own format.
    pub fn has_unsaved_work(&self) -> bool {
        !self.unsaved().is_empty()
    }

    /// What is not saved: an `edit`, one `sent` and not confirmed, or `typed` text.
    pub fn unsaved(&self) -> &'static str {
        let edited = self
            .summary
            .as_ref()
            .is_some_and(|s| s.editable && s.dirty && s.rev != self.saved_rev);
        let typed = self.label.is_unsaved() || !self.back.is_empty();
        let sent = !self.sent.is_empty() || self.lost.is_some();
        unsaved_kind(typed, sent, edited)
    }

    /// Show page `index` from its top left corner at the same zoom. Nothing stays
    /// selected.
    pub fn show_page(&mut self, index: u32) {
        self.pending_page = None;
        self.came_back = false;
        if self.active_page == index {
            return;
        }
        self.select(None);
        self.connect_from = None;
        self.active_page = index;
        self.transform.pan_x = 0.0;
        self.transform.pan_y = 0.0;
    }

    /// Show page `index` only when any unsaved label edit is confirmed.
    /// Keeps the current page, selection and unsaved text intact when `saved` is `false`
    /// or while an asynchronous label edit is still awaiting worker confirmation.
    pub fn show_page_if_saved(&mut self, index: u32, saved: bool) -> bool {
        if !saved {
            self.pending_page = None;
            return false;
        }
        if self.active_page == index {
            self.pending_page = None;
            self.came_back = false;
            return true;
        }
        if self.text_sent_rev.is_some() {
            self.pending_page = Some(index);
            return false;
        }
        self.show_page(index);
        true
    }

    pub fn on_summary(&mut self, summary: DiagramSummary) {
        self.sent.confirmed(summary.rev);
        self.left.retain(|text| text.rev > summary.rev);
        self.lost = self.lost.filter(|rev| summary.rev <= *rev);
        self.confirmed_summary = Some(summary.clone());
        let mut summary = summary;
        show_sent(&mut summary, &self.sent);
        if summary.pages.iter().all(|p| p.index != self.active_page) {
            self.active_page = summary.pages.first().map_or(0, |p| p.index);
            self.transform.pan_x = 0.0;
            self.transform.pan_y = 0.0;
        }
        // Keep stable selection if its ID still exists; orphan deleted targets without retargeting.
        self.also
            .retain(|target| label_of(&summary, *target).is_some());
        if let Some(target) = self.selected {
            if label_of(&summary, target).is_none() {
                self.text_discarded |= self.label.is_unsaved();
                self.selected = self.also.pop();
                self.came_back = false;
                self.gesture = None;
                self.active_guides.clear();
                let next = self.selected.and_then(|t| label_of(&summary, t));
                self.label.load(next.unwrap_or_default());
            } else {
                let text = label_of(&summary, target).unwrap_or_default();
                self.label.sync(text, summary.rev);
            }
        }
        if let Some(from) = self.connect_from {
            let exists = summary
                .pages
                .iter()
                .find(|p| p.index == from.page)
                .is_some_and(|p| p.nodes.iter().any(|n| n.id == from.node));
            if !exists {
                self.connect_from = None;
            }
        }
        let mut switch_to = None;
        if let Some(sent) = self.text_sent_rev {
            if summary.rev >= sent {
                self.text_sent_rev = None;
                if let Some(page) = self.pending_page.take() {
                    if !self.label.is_unsaved() && summary.pages.iter().any(|p| p.index == page) {
                        switch_to = Some(page);
                    }
                }
            }
        }
        self.inspect_failed = None;
        self.summary = Some(summary);
        self.lock_text();
        if let Some(page) = switch_to {
            self.show_page(page);
        }
    }

    /// Select a node or connector, and nothing else.
    pub fn select(&mut self, target: Option<SceneTarget>) {
        self.also.clear();
        self.go_to(target);
    }

    /// Take `target` to what is selected, or out of it.
    pub fn toggle(&mut self, target: SceneTarget) {
        if self.selected == Some(target) {
            let next = self.also.pop();
            self.go_to(next);
        } else if let Some(at) = self.also.iter().position(|other| *other == target) {
            self.also.remove(at);
        } else if self.also.len() + 1 < MAX_FORMAT_TARGETS {
            self.also.extend(self.selected);
            self.go_to(Some(target));
        }
    }

    /// The label of `target` is loaded only when it is another one than before, so taking
    /// hold of the node being edited keeps the text being typed.
    fn go_to(&mut self, target: Option<SceneTarget>) {
        self.came_back = false;
        self.gesture = None;
        self.active_guides.clear();
        if self.selected == target {
            return;
        }
        self.forget_line_focus();
        self.pending_page = None;
        if let Some(old) = self.selected {
            self.left
                .extend(self.label.leave(TextPlace::On(old), self.rev()));
        }
        self.text_discarded |= self.label.is_unsaved() && !self.can_edit();
        self.selected = target;
        if let Some(left) = target.and_then(|t| take_left(&mut self.left, TextPlace::On(t))) {
            return self.label.resume(left);
        }
        let text = target
            .and_then(|t| label_of(self.summary.as_ref()?, t))
            .unwrap_or_default();
        self.label.load(text);
        if let Some(back) = target.and_then(|t| take_left(&mut self.back, TextPlace::On(t))) {
            self.label.put_back(back.text, text, back.refused);
        }
    }

    /// The selected node or connector, when its label can be typed. Of several, none.
    pub fn text_target(&self) -> Option<SceneTarget> {
        self.label_target().filter(|_| !self.has_several())
    }

    /// What the label in the box belongs to, when the diagram can take it.
    fn label_target(&self) -> Option<SceneTarget> {
        let mute = self.selected_node().is_some_and(|n| n.mute);
        self.selected.filter(|_| self.can_edit() && !mute)
    }

    /// Something typed is waiting and no edit is on its way: send it now. One edit at a
    /// time, so that fast typing is sent in as many edits as the diagram can take.
    pub fn text_is_due(&self) -> bool {
        self.sent.is_empty() && self.label.is_waiting()
    }

    /// The typed label is longer than a diagram can hold.
    pub fn hold_long_text(&mut self) -> bool {
        self.label_target()
            .is_some_and(|target| self.label.hold_if_long(TextPlace::On(target)))
    }

    /// Take a label typed but not yet in the document, as an edit to send.
    pub fn take_text_edits(&mut self) -> Vec<SceneOp> {
        let rev = self.expected_rev() + 1;
        let Some(target) = self.label_target() else {
            return Vec::new();
        };
        let Some(op) = self.label.commit(TextPlace::On(target), rev) else {
            return Vec::new();
        };
        self.text_sent_rev = Some(rev);
        vec![op]
    }

    /// The label edit was refused. The box keeps what was typed, still unsaved.
    pub fn text_edits_refused(&mut self) {
        self.text_sent_rev = None;
        self.pending_page = None;
        let text = self
            .selected
            .and_then(|t| label_of(self.summary.as_ref()?, t))
            .unwrap_or_default();
        self.label.refused(text);
    }

    /// The selected node can be moved, resized and turned.
    pub fn can_move_selected(&self) -> bool {
        self.can_edit() && !self.has_several() && self.selected_node().is_some_and(|n| !n.locked)
    }

    pub fn can_edit(&self) -> bool {
        self.inspect_failed.is_none() && self.summary.as_ref().is_some_and(|s| s.editable)
    }

    pub fn is_partial(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.partial)
    }

    /// Why the diagram is open for viewing only, when it is not its size.
    pub fn why_view_only(&self, arabic: bool) -> Option<&str> {
        let summary = self.summary.as_ref()?;
        let why = summary.view_only[usize::from(arabic)].as_str();
        (!summary.editable && !summary.too_large && !why.is_empty()).then_some(why)
    }

    /// The page on screen has a label in the file that is not shown.
    pub fn hides_a_label(&self) -> bool {
        self.active_page_summary().is_some_and(|p| p.hides_a_label)
    }

    pub fn is_simplified(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.import_simplified)
    }

    /// Simplified or read-only imports can NEVER silently overwrite the original file.
    pub fn can_overwrite_original(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|s| s.editable && !s.import_simplified && s.format == LocalFormat::Drawio)
    }

    pub fn begin_drag(
        &mut self,
        target: SceneTarget,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.can_edit() {
            return Err(WebErrorCode::Permission);
        }
        // Only the connector that was selected before the press has handles.
        let held = (self.line_target())
            .filter(|(page, edge)| {
                target
                    == SceneTarget::Edge {
                        page: *page,
                        edge: *edge,
                    }
            })
            .and_then(|_| self.line_part_at(start_page));
        let gesture = self.move_of(target, start_page, pointer_id);
        self.select(Some(target));
        if let Some(held) = held {
            return self.begin_line(held, start_page, pointer_id);
        }
        if self.selected_node().is_some_and(|n| n.locked) {
            // A locked node can be selected, not moved.
            return Err(WebErrorCode::Permission);
        }
        self.gesture = Some(gesture);
        Ok(())
    }

    /// Like [`Self::begin_drag`], but nothing is selected yet: without a drag, the release
    /// takes `target` to what is selected, or out of it.
    pub fn begin_toggle(
        &mut self,
        target: SceneTarget,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) {
        if self.can_edit() {
            let mut gesture = self.move_of(target, start_page, pointer_id);
            gesture.toggles = true;
            self.gesture = Some(gesture);
        }
    }

    fn move_of(
        &self,
        target: SceneTarget,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Gesture {
        let rev = self.expected_rev();
        match target {
            SceneTarget::Node { page, node } => {
                if let Some(bounds) = self
                    .summary
                    .as_ref()
                    .and_then(|s| s.pages.iter().find(|p| p.index == page))
                    .and_then(|p| p.nodes.iter().find(|n| n.id == node))
                    .map(|n| n.bounds)
                {
                    Gesture::begin_move(target, bounds, start_page, rev, pointer_id)
                } else {
                    Gesture::begin(target, start_page, rev, pointer_id)
                }
            }
            _ => Gesture::begin(target, start_page, rev, pointer_id),
        }
    }

    pub fn begin_resize(
        &mut self,
        target: SceneTarget,
        handle: ResizeHandle,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.can_edit() {
            return Err(WebErrorCode::Permission);
        }
        let SceneTarget::Node { page, node } = target else {
            return Err(WebErrorCode::Unsupported);
        };
        let shape = self
            .summary
            .as_ref()
            .and_then(|s| s.pages.iter().find(|p| p.index == page))
            .and_then(|p| p.nodes.iter().find(|n| n.id == node))
            .filter(|n| !n.locked)
            .map(|n| (n.bounds, n.angle.degrees()))
            .ok_or(WebErrorCode::Conflict)?;
        let rev = self.expected_rev();
        self.select(Some(target));
        self.gesture = Some(Gesture::begin_resize(
            target, shape, handle, start_page, rev, pointer_id,
        ));
        Ok(())
    }

    pub fn begin_rotate(
        &mut self,
        target: SceneTarget,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.can_edit() {
            return Err(WebErrorCode::Permission);
        }
        let SceneTarget::Node { page, node } = target else {
            return Err(WebErrorCode::Unsupported);
        };
        let n = self
            .summary
            .as_ref()
            .and_then(|s| s.pages.iter().find(|p| p.index == page))
            .and_then(|p| p.nodes.iter().find(|n| n.id == node))
            .filter(|n| !n.locked)
            .ok_or(WebErrorCode::Conflict)?;
        let center = ScenePoint::new(
            n.bounds.x() + n.bounds.w() * 0.5,
            n.bounds.y() + n.bounds.h() * 0.5,
        )?;
        let initial_deg = n.angle.degrees();
        let rev = self.expected_rev();
        self.select(Some(target));
        self.gesture = Some(Gesture::begin_rotate(
            target,
            center,
            initial_deg,
            start_page,
            rev,
            pointer_id,
        ));
        Ok(())
    }

    pub fn begin_connect_drag(
        &mut self,
        from: PortRef,
        start_page: ScenePoint,
        pointer_id: Option<i32>,
    ) -> Result<(), WebErrorCode> {
        if !self.can_edit() {
            return Err(WebErrorCode::Permission);
        }
        let rev = self.expected_rev();
        self.gesture = Some(Gesture::begin_connect(from, start_page, rev, pointer_id));
        Ok(())
    }

    pub fn update_drag(
        &mut self,
        latest_page: ScenePoint,
        input: DragInput,
    ) -> Result<(), WebErrorCode> {
        let others: Vec<SceneRect> = self
            .active_page_summary()
            .map(|p| {
                let exclude = match self.gesture.map(|g| g.target) {
                    Some(SceneTarget::Node { node, .. }) => Some(node),
                    _ => None,
                };
                p.nodes
                    .iter()
                    .filter(|n| Some(n.id) != exclude)
                    .map(|n| n.bounds)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(gesture) = self.gesture.as_mut() {
            let guides = gesture.drag(latest_page, input, &others)?;
            let mut held = *gesture;
            if held.toggles && held.started {
                // It is a drag after all, and that is of one object.
                held.toggles = false;
                self.select(Some(held.target));
                if self.selected_node().is_some_and(|n| n.locked) {
                    return Ok(());
                }
                self.gesture = Some(held);
            }
            self.active_guides = guides;
        }
        Ok(())
    }

    pub fn cancel_drag(&mut self) {
        self.gesture = None;
        self.active_guides.clear();
    }

    pub fn finish_drag(&mut self) -> Result<Option<SceneOp>, WebErrorCode> {
        self.active_guides.clear();
        self.line_let_go();
        let Some(gesture) = self.gesture.take() else {
            return Ok(None);
        };
        if gesture.toggles {
            self.toggle(gesture.target);
            return Ok(None);
        }
        let op = self.op_of(gesture);
        if matches!(gesture.kind, GestureKind::Line { .. }) && !matches!(op, Ok(Some(_))) {
            self.line_stays();
        }
        op
    }

    /// What `gesture` does to the diagram when it ends as it is now.
    fn op_of(&self, gesture: Gesture) -> Result<Option<SceneOp>, WebErrorCode> {
        if let GestureKind::Line { handle, input } = gesture.kind {
            return Ok(self.line_op(gesture, handle, input));
        }
        if matches!(gesture.target, SceneTarget::Edge { .. }) {
            // A connector goes where its shapes go.
            return Ok(None);
        }
        let page = self.active_page_summary();
        let node = page.and_then(|p| {
            p.nodes
                .iter()
                .find(|n| gesture.target.semantic_id() == n.id)
        });
        let rev = if node.is_some_and(|n| gesture.finds(n.bounds, n.angle.degrees())) {
            gesture.base_rev
        } else {
            self.expected_rev()
        };
        if matches!(gesture.kind, GestureKind::Connect { .. }) {
            let latest = gesture.latest;
            if let Some(page) = self.active_page_summary() {
                if let Some(target_node_id) = tools::hit_test_page_node(page, latest) {
                    if let Some(node) = page.nodes.iter().find(|n| n.id == target_node_id) {
                        let port = tools::nearest_port(node, latest);
                        return gesture.finish_connect(
                            rev,
                            PortRef {
                                page: page.index,
                                node: target_node_id,
                                port,
                            },
                            true,
                        );
                    }
                }
            }
            return Ok(None);
        }
        gesture.finish(rev)
    }

    /// What the diagram is drawn with while something is dragged: the edit that letting go
    /// here would make, or a new connector that has only reached the pointer.
    pub fn trial(&self) -> Option<SceneTrial> {
        let gesture = self.gesture.filter(|g| g.started && !g.toggles)?;
        match (self.op_of(gesture), gesture.kind) {
            (Ok(Some(op)), _) => Some(SceneTrial::Edit(op)),
            (_, GestureKind::Connect { from }) => Some(SceneTrial::Line {
                from,
                to: gesture.latest,
            }),
            _ => None,
        }
    }

    /// Drop transient drag ghosts on worker restart while keeping pending text draft and stable selection.
    /// `held`: the edits on their way are kept aside as drafts and not applied. Else they
    /// are sent again by themselves.
    pub fn on_worker_restarted(&mut self, held: bool) {
        if held {
            self.lost = Some(self.rev());
            self.sent.clear();
            self.summary = self.confirmed_summary.clone();
            self.text_sent_rev = None;
            self.pending_page = None;
        }
        self.gesture = None;
        self.line_stays();
        self.active_guides.clear();
        self.connect_from = None;
        self.worker_restarted_notice = true;
    }
}

/// Show the moves, resizes, turns and looks still on their way.
fn show_sent(summary: &mut DiagramSummary, sent: &SentEdits) {
    if sent.is_empty() {
        return;
    }
    for page in &mut summary.pages {
        for node in &mut page.nodes {
            let target = SceneTarget::Node {
                page: page.index,
                node: node.id,
            };
            let (bounds, deg) = sent.shown(target, node.bounds, node.angle.degrees());
            node.bounds = bounds;
            if let Ok(angle) = SceneAngle::new(deg) {
                node.angle = angle;
            }
            node.look = sent
                .look_changes(0, target)
                .fold(node.look, |look, change| look.with(change));
        }
        for edge in &mut page.edges {
            let target = SceneTarget::Edge {
                page: page.index,
                edge: edge.id,
            };
            edge.look = sent
                .look_changes(0, target)
                .fold(edge.look, |look, change| look.with(change));
        }
    }
}

/// How `target` looks in `summary`, with the kind of a node.
fn look_of(summary: &DiagramSummary, target: SceneTarget) -> Option<ObjectLook> {
    let on = |index| summary.pages.iter().find(|p| p.index == index);
    match target {
        SceneTarget::Node { page, node } => {
            let node = on(page)?.nodes.iter().find(|n| n.id == node)?;
            Some((Some(node.kind), node.look))
        }
        SceneTarget::Edge { page, edge } => {
            let edge = on(page)?.edges.iter().find(|e| e.id == edge)?;
            Some((None, edge.look))
        }
        SceneTarget::Shape { .. } => None,
    }
}

/// Label text of a node or connector in `summary`.
fn label_of(summary: &DiagramSummary, target: SceneTarget) -> Option<&str> {
    match target {
        SceneTarget::Node { page, node } => {
            let page = summary.pages.iter().find(|p| p.index == page)?;
            Some(&page.nodes.iter().find(|n| n.id == node)?.label)
        }
        SceneTarget::Edge { page, edge } => {
            let page = summary.pages.iter().find(|p| p.index == page)?;
            Some(&page.edges.iter().find(|e| e.id == edge)?.label)
        }
        SceneTarget::Shape { .. } => None,
    }
}
