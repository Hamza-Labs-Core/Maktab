//! Rosoom diagram web editor state, outline, and connector tools (`S01-06`).

pub mod outline;
pub mod tools;

use crate::scene::{Gesture, SceneTransform};
use maktab_protocol::web::scene::{
    DiagramPageSummary, DiagramSummary, PortRef, SceneOp, ScenePoint, SceneTarget,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};

/// Main-thread state for the Rosoom diagram editor.
#[derive(Clone, Debug, Default)]
pub struct RosoomEditorState {
    pub summary: Option<DiagramSummary>,
    pub active_page: u32,
    pub selected: Option<SceneTarget>,
    pub transform: SceneTransform,
    pub gesture: Option<Gesture>,
    pub connect_from: Option<PortRef>,
    pub snap_grid: f32,
    pub label_draft: String,
    pub label_rtl: Option<bool>,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
}

impl RosoomEditorState {
    pub fn reset(&mut self) {
        *self = Self {
            snap_grid: 10.0,
            ..Self::default()
        };
    }

    pub fn active_page_summary(&self) -> Option<&DiagramPageSummary> {
        let sum = self.summary.as_ref()?;
        sum.pages
            .iter()
            .find(|p| p.index == self.active_page)
            .or_else(|| sum.pages.first())
    }

    pub fn on_summary(&mut self, summary: DiagramSummary) {
        if summary.pages.iter().all(|p| p.index != self.active_page) {
            self.active_page = summary.pages.first().map_or(0, |p| p.index);
        }
        // Keep stable selection if its ID still exists; orphan deleted targets without retargeting.
        if let Some(target) = self.selected {
            let exists = match target {
                SceneTarget::Node { page, node } => summary
                    .pages
                    .iter()
                    .find(|p| p.index == page)
                    .is_some_and(|p| p.nodes.iter().any(|n| n.id == node)),
                SceneTarget::Edge { page, edge } => summary
                    .pages
                    .iter()
                    .find(|p| p.index == page)
                    .is_some_and(|p| p.edges.iter().any(|e| e.id == edge)),
                SceneTarget::Shape { .. } => false,
            };
            if !exists {
                self.selected = None;
                self.gesture = None;
            } else if self.label_draft.is_empty() {
                self.sync_label_from_summary(&summary, target);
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
        self.summary = Some(summary);
    }

    fn sync_label_from_summary(&mut self, summary: &DiagramSummary, target: SceneTarget) {
        match target {
            SceneTarget::Node { page, node } => {
                if let Some(n) = summary
                    .pages
                    .iter()
                    .find(|p| p.index == page)
                    .and_then(|p| p.nodes.iter().find(|n| n.id == node))
                {
                    self.label_draft = n.label.clone();
                    self.label_rtl = n.rtl;
                }
            }
            SceneTarget::Edge { page, edge } => {
                if let Some(e) = summary
                    .pages
                    .iter()
                    .find(|p| p.index == page)
                    .and_then(|p| p.edges.iter().find(|e| e.id == edge))
                {
                    self.label_draft = e.label.clone();
                    self.label_rtl = e.rtl;
                }
            }
            SceneTarget::Shape { .. } => {}
        }
    }

    pub fn select(&mut self, target: Option<SceneTarget>) {
        self.selected = target;
        self.gesture = None;
        if let (Some(t), Some(sum)) = (target, self.summary.clone()) {
            self.sync_label_from_summary(&sum, t);
        } else {
            self.label_draft.clear();
            self.label_rtl = None;
        }
    }

    pub fn can_edit(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.editable)
    }

    pub fn is_partial(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.partial)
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
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        self.selected = Some(target);
        self.gesture = Some(Gesture::begin(target, start_page, rev, pointer_id));
        Ok(())
    }

    pub fn update_drag(&mut self, latest_page: ScenePoint) -> Result<(), WebErrorCode> {
        if let Some(gesture) = self.gesture.as_mut() {
            gesture.update(latest_page, self.snap_grid)?;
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

    /// Drop transient drag ghosts on worker restart while keeping pending text draft and stable selection.
    pub fn on_worker_restarted(&mut self) {
        self.gesture = None;
        self.connect_from = None;
        self.worker_restarted_notice = true;
    }
}
