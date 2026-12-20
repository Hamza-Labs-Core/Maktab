//! Shared scene projection, CSS-to-page inverse transforms, grid & object snapping,
//! arrow/Shift+arrow nudging, and reversible pointer gestures (move, resize, rotate,
//! and port-to-port connect) for Rosoom diagrams and Shara2e7 slides (`S01-06`).
//!
//! No engine crates are linked here: this module operates purely on finite protocol
//! coordinates and emits one revision-bound [`SceneOp`] on pointer release.

use maktab_protocol::web::scene::{
    PortRef, SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget,
};
use maktab_protocol::web::WebErrorCode;

/// Minimum and maximum supported canvas zoom scale.
pub const MIN_SCENE_ZOOM: f32 = 0.25;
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
    let (s, c) = rad.sin_cos();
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

/// Corner handle used during pointer resize gestures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResizeHandle {
    Nw,
    Ne,
    Sw,
    Se,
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
    },
    Rotate {
        center: ScenePoint,
        initial_deg: f32,
        start_pointer_deg: f32,
    },
    Connect {
        from: PortRef,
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
    pub pointer_id: Option<i32>,
}

impl Gesture {
    pub fn begin(
        target: SceneTarget,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        Self {
            target,
            kind: GestureKind::Move { initial: None },
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn begin_move(
        target: SceneTarget,
        initial: SceneRect,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        Self {
            target,
            kind: GestureKind::Move {
                initial: Some(initial),
            },
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn begin_resize(
        target: SceneTarget,
        initial: SceneRect,
        handle: ResizeHandle,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        Self {
            target,
            kind: GestureKind::Resize { initial, handle },
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn begin_rotate(
        target: SceneTarget,
        center: ScenePoint,
        initial_deg: f32,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        let start_pointer_deg = (start.y() - center.y())
            .atan2(start.x() - center.x())
            .to_degrees();
        Self {
            target,
            kind: GestureKind::Rotate {
                center,
                initial_deg,
                start_pointer_deg,
            },
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn begin_connect(
        from: PortRef,
        start: ScenePoint,
        base_rev: u32,
        pointer_id: Option<i32>,
    ) -> Self {
        Self {
            target: SceneTarget::Node {
                page: from.page,
                node: from.node,
            },
            kind: GestureKind::Connect { from },
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn update(&mut self, latest: ScenePoint, snap_grid: f32) -> Result<(), WebErrorCode> {
        self.update_with_objects(latest, snap_grid, &[])?;
        Ok(())
    }

    pub fn update_with_objects(
        &mut self,
        latest: ScenePoint,
        snap_grid: f32,
        others: &[SceneRect],
    ) -> Result<Vec<SnapGuide>, WebErrorCode> {
        match self.kind {
            GestureKind::Move {
                initial: Some(rect),
            } => {
                let raw_x = rect.x() + (latest.x() - self.start.x());
                let raw_y = rect.y() + (latest.y() - self.start.y());
                let (sx, sy, guides) = snap_rect_to_objects_and_grid(
                    raw_x,
                    raw_y,
                    rect.w(),
                    rect.h(),
                    others,
                    snap_grid,
                    OBJECT_SNAP_TOLERANCE_PX,
                );
                let dx = sx - rect.x();
                let dy = sy - rect.y();
                self.latest = ScenePoint::new(self.start.x() + dx, self.start.y() + dy)?;
                Ok(guides)
            }
            GestureKind::Move { initial: None } => {
                let snapped = if snap_grid > 0.0 {
                    let dx = snap_value(latest.x() - self.start.x(), snap_grid);
                    let dy = snap_value(latest.y() - self.start.y(), snap_grid);
                    ScenePoint::new(self.start.x() + dx, self.start.y() + dy)?
                } else {
                    latest
                };
                self.latest = snapped;
                Ok(Vec::new())
            }
            GestureKind::Resize { .. } => {
                let snapped = if snap_grid > 0.0 {
                    snap_point(latest, snap_grid)?
                } else {
                    latest
                };
                self.latest = snapped;
                Ok(Vec::new())
            }
            GestureKind::Rotate { .. } | GestureKind::Connect { .. } => {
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
        let (dx, dy) = self.ghost_delta();
        match self.kind {
            GestureKind::Move {
                initial: Some(rect),
            } => SceneRect::new(rect.x() + dx, rect.y() + dy, rect.w(), rect.h()).ok(),
            GestureKind::Resize { initial, handle } => {
                let min_sz = 24.0f32;
                let (x, y, w, h) = match handle {
                    ResizeHandle::Se => (
                        initial.x(),
                        initial.y(),
                        (initial.w() + dx).max(min_sz),
                        (initial.h() + dy).max(min_sz),
                    ),
                    ResizeHandle::Sw => {
                        let next_w = (initial.w() - dx).max(min_sz);
                        let next_x = initial.x() + (initial.w() - next_w);
                        (next_x, initial.y(), next_w, (initial.h() + dy).max(min_sz))
                    }
                    ResizeHandle::Ne => {
                        let next_h = (initial.h() - dy).max(min_sz);
                        let next_y = initial.y() + (initial.h() - next_h);
                        (initial.x(), next_y, (initial.w() + dx).max(min_sz), next_h)
                    }
                    ResizeHandle::Nw => {
                        let next_w = (initial.w() - dx).max(min_sz);
                        let next_h = (initial.h() - dy).max(min_sz);
                        (
                            initial.x() + (initial.w() - next_w),
                            initial.y() + (initial.h() - next_h),
                            next_w,
                            next_h,
                        )
                    }
                };
                SceneRect::new(x, y, w, h).ok()
            }
            _ => None,
        }
    }

    /// Preview angle (degrees) during a Rotate gesture.
    pub fn ghost_angle_deg(&self) -> Option<f32> {
        let GestureKind::Rotate {
            center,
            initial_deg,
            start_pointer_deg,
        } = self.kind
        else {
            return None;
        };
        let cur = (self.latest.y() - center.y())
            .atan2(self.latest.x() - center.x())
            .to_degrees();
        Some(initial_deg + (cur - start_pointer_deg))
    }

    /// Convert a finished Move/Resize/Rotate gesture into one revision-bound [`SceneOp`].
    pub fn finish(self, current_rev: u32) -> Result<Option<SceneOp>, WebErrorCode> {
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
                let Some(next) = self.ghost_rect() else {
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
                let Some(next_deg) = self.ghost_angle_deg() else {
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
            GestureKind::Connect { .. } => Ok(None),
        }
    }

    /// Complete a port-to-port Connect gesture against a resolved destination [`PortRef`].
    pub fn finish_connect(
        self,
        current_rev: u32,
        to: PortRef,
        orthogonal: bool,
    ) -> Result<Option<SceneOp>, WebErrorCode> {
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
            orthogonal,
            label: String::new(),
        }))
    }
}
