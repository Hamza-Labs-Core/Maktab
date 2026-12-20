//! Rosoom diagram web editor state, outline, and connector tools (`S01-06`).

pub mod outline;
pub mod tools;

use crate::scene::{Gesture, ResizeHandle, SceneTransform, SnapGuide};
use maktab_protocol::web::scene::{
    DiagramNodeSummary, DiagramPageSummary, DiagramSummary, PortRef, SceneOp, ScenePoint,
    SceneRect, SceneTarget,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};

/// Main-thread state for the Rosoom diagram editor.
#[derive(Clone, Debug)]
pub struct RosoomEditorState {
    pub summary: Option<DiagramSummary>,
    pub active_page: u32,
    pub selected: Option<SceneTarget>,
    pub transform: SceneTransform,
    pub gesture: Option<Gesture>,
    pub active_guides: Vec<SnapGuide>,
    pub connect_from: Option<PortRef>,
    pub snap_grid: f32,
    pub label_draft: String,
    pub label_rtl: Option<bool>,
    pub simplified_copy_acknowledged: bool,
    pub worker_restarted_notice: bool,
}

impl Default for RosoomEditorState {
    fn default() -> Self {
        Self {
            summary: None,
            active_page: 0,
            selected: None,
            transform: SceneTransform::default(),
            gesture: None,
            active_guides: Vec::new(),
            connect_from: None,
            snap_grid: 10.0,
            label_draft: String::new(),
            label_rtl: None,
            simplified_copy_acknowledged: false,
            worker_restarted_notice: false,
        }
    }
}

impl RosoomEditorState {
    pub fn reset(&mut self) {
        *self = Self::default();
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
                self.active_guides.clear();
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
        self.active_guides.clear();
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
        self.select(Some(target));
        let gesture = match target {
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
        };
        self.gesture = Some(gesture);
        Ok(())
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
        let bounds = self
            .summary
            .as_ref()
            .and_then(|s| s.pages.iter().find(|p| p.index == page))
            .and_then(|p| p.nodes.iter().find(|n| n.id == node))
            .map(|n| n.bounds)
            .ok_or(WebErrorCode::Conflict)?;
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        self.select(Some(target));
        self.gesture = Some(Gesture::begin_resize(
            target, bounds, handle, start_page, rev, pointer_id,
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
            .ok_or(WebErrorCode::Conflict)?;
        let center = ScenePoint::new(
            n.bounds.x() + n.bounds.w() * 0.5,
            n.bounds.y() + n.bounds.h() * 0.5,
        )?;
        let initial_deg = n.angle.degrees();
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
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
        let rev = self.summary.as_ref().map_or(0, |s| s.rev);
        self.gesture = Some(Gesture::begin_connect(from, start_page, rev, pointer_id));
        Ok(())
    }

    pub fn update_drag(&mut self, latest_page: ScenePoint) -> Result<(), WebErrorCode> {
        let others: Vec<SceneRect> = self
            .active_page_summary()
            .map(|p| {
                let exclude = match self.selected {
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
        if matches!(gesture.kind, crate::scene::GestureKind::Connect { .. }) {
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

    /// Drop transient drag ghosts on worker restart while keeping pending text draft and stable selection.
    pub fn on_worker_restarted(&mut self) {
        self.gesture = None;
        self.active_guides.clear();
        self.connect_from = None;
        self.worker_restarted_notice = true;
    }
}
