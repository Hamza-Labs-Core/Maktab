//! Shara2e7 presentation web editor, slide sorter, presenter mode, and isolated audience
//! channel (`S01-06`).

pub mod audience;
pub mod presenter;
pub mod slides;

use crate::scene::{Gesture, SceneTransform};
use maktab_protocol::web::scene::{
    DeckSummary, PresentState, SceneOp, ScenePoint, SceneTarget, SlideSummary,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use presenter::PresenterController;

/// Main-thread state for the Shara2e7 presentation editor and presenter session.
#[derive(Clone, Debug, Default)]
pub struct Shara2e7EditorState {
    pub summary: Option<DeckSummary>,
    pub active_slide: Option<u64>,
    pub selected_shape: Option<u64>,
    pub transform: SceneTransform,
    pub gesture: Option<Gesture>,
    pub shape_text_draft: String,
    pub shape_text_rtl: Option<bool>,
    pub notes_draft: String,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
    pub presenter: PresenterController,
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

    pub fn on_summary(&mut self, summary: DeckSummary) {
        // Restore active slide by stable SlideId; never silently retarget a deleted slide by index
        // except falling back to slide 0 when the previous ID was explicitly deleted.
        let active_still_exists = self
            .active_slide
            .is_some_and(|id| summary.slides.iter().any(|s| s.id == id));
        if !active_still_exists {
            self.active_slide = summary.slides.first().map(|s| s.id);
            self.selected_shape = None;
            self.gesture = None;
        }
        if let (Some(slide_id), Some(shape_id)) = (self.active_slide, self.selected_shape) {
            let exists = summary
                .slides
                .iter()
                .find(|s| s.id == slide_id)
                .is_some_and(|s| s.shapes.iter().any(|sh| sh.id == shape_id));
            if !exists {
                self.selected_shape = None;
                self.gesture = None;
            } else if self.shape_text_draft.is_empty() {
                if let Some(sh) = summary
                    .slides
                    .iter()
                    .find(|s| s.id == slide_id)
                    .and_then(|s| s.shapes.iter().find(|sh| sh.id == shape_id))
                {
                    self.shape_text_draft = sh.text.clone();
                    self.shape_text_rtl = Some(sh.rtl);
                }
            }
        }
        if let Some(slide_id) = self.active_slide {
            if let Some(sl) = summary.slides.iter().find(|s| s.id == slide_id) {
                if self.notes_draft.is_empty() && !sl.notes.is_empty() {
                    self.notes_draft = sl.notes.clone();
                }
            }
        }
        self.summary = Some(summary);
    }

    pub fn select_slide(&mut self, slide_id: u64) -> bool {
        let Some(sum) = self.summary.as_ref() else {
            return false;
        };
        let Some(sl) = sum.slides.iter().find(|s| s.id == slide_id) else {
            return false;
        };
        self.active_slide = Some(slide_id);
        self.selected_shape = sl.shapes.first().map(|sh| sh.id);
        self.gesture = None;
        self.notes_draft = sl.notes.clone();
        if let Some(sh) = sl.shapes.first() {
            self.shape_text_draft = sh.text.clone();
            self.shape_text_rtl = Some(sh.rtl);
        } else {
            self.shape_text_draft.clear();
            self.shape_text_rtl = None;
        }
        true
    }

    pub fn select_shape(&mut self, shape_id: Option<u64>) {
        self.selected_shape = shape_id;
        self.gesture = None;
        let Some(sid) = self.active_slide else {
            return;
        };
        if let (Some(sh_id), Some(sum)) = (shape_id, self.summary.as_ref()) {
            if let Some(sh) = sum
                .slides
                .iter()
                .find(|s| s.id == sid)
                .and_then(|s| s.shapes.iter().find(|sh| sh.id == sh_id))
            {
                self.shape_text_draft = sh.text.clone();
                self.shape_text_rtl = Some(sh.rtl);
            }
        } else {
            self.shape_text_draft.clear();
            self.shape_text_rtl = None;
        }
    }

    pub fn is_editing_mode(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.editing) && !self.presenter.is_editing_locked()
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
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        self.selected_shape = Some(shape_id);
        self.gesture = Some(Gesture::begin(
            SceneTarget::Shape {
                slide: slide_id,
                shape: shape_id,
            },
            start_page,
            rev,
            pointer_id,
        ));
        Ok(())
    }

    pub fn update_drag(&mut self, latest_page: ScenePoint) -> Result<(), WebErrorCode> {
        if let Some(gesture) = self.gesture.as_mut() {
            gesture.update(latest_page, 8.0)?;
        }
        Ok(())
    }

    pub fn cancel_drag(&mut self) {
        self.gesture = None;
    }

    pub fn finish_drag(&mut self) -> Result<Option<SceneOp>, WebErrorCode> {
        let Some(gesture) = self.gesture.take() else {
            return Ok(None);
        };
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        gesture.finish(rev)
    }

    /// Handle worker crash/restart: drop transient ghosts, preserve pending drafts,
    /// and if presenting, blank audience + pause timer + require explicit Resume.
    pub fn on_worker_restarted(&mut self, now_ms: u64) -> bool {
        self.gesture = None;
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
