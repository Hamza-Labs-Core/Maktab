//! Shara2e7 presentation web editor, slide sorter, presenter mode, and isolated audience
//! channel (`S01-06`).

pub mod audience;
pub mod presenter;
pub mod slides;

use crate::scene::{Gesture, ResizeHandle, SceneTransform, SnapGuide};
use maktab_protocol::web::scene::{
    DeckSummary, PresentState, SceneOp, ScenePoint, SceneRect, SceneTarget, SlideDetail,
    SlideShapeSummary, SlideSummary,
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
    /// True when the active slide's full detail failed to load due to size cap; blocks writing back clipped text.
    pub detail_limit_exceeded: bool,
    pub selected_shape: Option<u64>,
    pub transform: SceneTransform,
    pub gesture: Option<Gesture>,
    pub active_guides: Vec<SnapGuide>,
    pub snap_grid: f32,
    pub shape_text_draft: String,
    pub shape_text_rtl: Option<bool>,
    pub notes_draft: String,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
    pub presenter: PresenterController,
}

impl Default for Shara2e7EditorState {
    fn default() -> Self {
        Self {
            summary: None,
            active_slide: None,
            active_detail: None,
            detail_limit_exceeded: false,
            selected_shape: None,
            transform: SceneTransform::default(),
            gesture: None,
            active_guides: Vec::new(),
            snap_grid: 10.0,
            shape_text_draft: String::new(),
            shape_text_rtl: None,
            notes_draft: String::new(),
            simplified_copy_acknowledged: false,
            worker_restarted_notice: false,
            presenter: PresenterController::default(),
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

    pub fn on_summary(&mut self, summary: DeckSummary) {
        let active_still_exists = self
            .active_slide
            .is_some_and(|id| summary.slides.iter().any(|s| s.id == id));
        if !active_still_exists {
            self.active_slide = summary.slides.first().map(|s| s.id);
            self.active_detail = None;
            self.detail_limit_exceeded = false;
            self.selected_shape = None;
            self.gesture = None;
            self.active_guides.clear();
            self.notes_draft.clear();
            self.shape_text_draft.clear();
            self.shape_text_rtl = None;
        }
        self.summary = Some(summary);
    }

    /// Apply full untruncated per-slide detail received from the worker.
    /// Ignores stale out-of-order replies for slides that are no longer active/presented.
    pub fn on_slide_detail(&mut self, detail: SlideDetail) {
        let expected_id = if self.presenter.is_presenting() {
            self.presenter.current_slide_id().or(self.active_slide)
        } else {
            self.active_slide
        };
        if expected_id != Some(detail.id) {
            return;
        }
        self.detail_limit_exceeded = false;
        let slide_changed = self.active_detail.as_ref().map(|d| d.id) != Some(detail.id);
        let target_is_editor_slide = self.active_slide == Some(detail.id);
        if target_is_editor_slide {
            if let Some(shape_id) = self.selected_shape {
                if detail.shapes.iter().all(|sh| sh.id != shape_id) {
                    self.selected_shape = detail.shapes.first().map(|sh| sh.id);
                    self.gesture = None;
                    self.active_guides.clear();
                }
            } else if slide_changed {
                self.selected_shape = detail.shapes.first().map(|sh| sh.id);
            }
            if slide_changed || self.notes_draft.is_empty() {
                self.notes_draft = detail.notes.clone();
            }
            if let Some(sh_id) = self.selected_shape {
                if let Some(sh) = detail.shapes.iter().find(|s| s.id == sh_id) {
                    if slide_changed || self.shape_text_draft.is_empty() {
                        self.shape_text_draft = sh.text.clone();
                        self.shape_text_rtl = Some(sh.rtl);
                    }
                }
            } else {
                self.shape_text_draft.clear();
                self.shape_text_rtl = None;
            }
        }
        self.active_detail = Some(detail);
    }

    pub fn on_slide_detail_failed(&mut self, code: WebErrorCode) {
        if code == WebErrorCode::Limit {
            self.detail_limit_exceeded = true;
        }
    }

    pub fn select_slide(&mut self, slide_id: u64) -> bool {
        let Some(sum) = self.summary.as_ref() else {
            return false;
        };
        if sum.slides.iter().all(|s| s.id != slide_id) {
            return false;
        }
        self.active_slide = Some(slide_id);
        self.selected_shape = None;
        self.gesture = None;
        self.active_guides.clear();
        self.detail_limit_exceeded = false;
        if let Some(detail) = self.active_detail.as_ref().filter(|d| d.id == slide_id) {
            self.notes_draft = detail.notes.clone();
            if let Some(sh) = detail.shapes.first() {
                self.selected_shape = Some(sh.id);
                self.shape_text_draft = sh.text.clone();
                self.shape_text_rtl = Some(sh.rtl);
            } else {
                self.shape_text_draft.clear();
                self.shape_text_rtl = None;
            }
        } else {
            self.notes_draft.clear();
            self.shape_text_draft.clear();
            self.shape_text_rtl = None;
        }
        true
    }

    pub fn select_shape(&mut self, shape_id: Option<u64>) {
        self.selected_shape = shape_id;
        self.gesture = None;
        self.active_guides.clear();
        let found = shape_id.and_then(|sh_id| {
            self.active_slide_detail().and_then(|detail| {
                detail
                    .shapes
                    .iter()
                    .find(|s| s.id == sh_id)
                    .map(|sh| (sh.text.clone(), sh.rtl))
            })
        });
        if let Some((text, rtl)) = found {
            self.shape_text_draft = text;
            self.shape_text_rtl = Some(rtl);
            return;
        }
        self.shape_text_draft.clear();
        self.shape_text_rtl = None;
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
        let bounds = self
            .active_slide_detail()
            .and_then(|d| d.shapes.iter().find(|sh| sh.id == shape_id))
            .map(|sh| sh.bounds)
            .ok_or(WebErrorCode::Conflict)?;
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        self.select_shape(Some(shape_id));
        self.gesture = Some(Gesture::begin_resize(
            SceneTarget::Shape {
                slide: slide_id,
                shape: shape_id,
            },
            bounds,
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
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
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

    pub fn update_drag(&mut self, latest_page: ScenePoint) -> Result<(), WebErrorCode> {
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
            let guides = gesture.update_with_objects(latest_page, self.snap_grid, &others)?;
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
