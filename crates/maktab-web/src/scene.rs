//! Shared scene projection, CSS-to-page inverse transforms, snapping, and reversible
//! pointer drag gestures for Rosoom diagrams and Shara2e7 slides (`S01-06`).
//!
//! No engine crates are linked here: this module operates purely on finite protocol
//! coordinates and emits one revision-bound [`SceneOp`] on pointer release.

use maktab_protocol::web::scene::{SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget};
use maktab_protocol::web::WebErrorCode;

/// Minimum and maximum supported canvas zoom scale.
pub const MIN_SCENE_ZOOM: f32 = 0.25;
pub const MAX_SCENE_ZOOM: f32 = 8.0;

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

/// Active reversible local drag ghost held on the main thread until pointer release or cancel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gesture {
    pub target: SceneTarget,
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
            start,
            latest: start,
            base_rev,
            pointer_id,
        }
    }

    pub fn update(&mut self, latest: ScenePoint, snap_grid: f32) -> Result<(), WebErrorCode> {
        let snapped = if snap_grid > 0.0 {
            let dx = snap_value(latest.x() - self.start.x(), snap_grid);
            let dy = snap_value(latest.y() - self.start.y(), snap_grid);
            ScenePoint::new(self.start.x() + dx, self.start.y() + dy)?
        } else {
            latest
        };
        self.latest = snapped;
        Ok(())
    }

    /// Current reversible ghost offset `(dx, dy)` in page coordinates.
    pub fn ghost_delta(&self) -> (f32, f32) {
        (
            self.latest.x() - self.start.x(),
            self.latest.y() - self.start.y(),
        )
    }

    /// Convert the finished gesture into one revision-bound `SceneOp::Move` if the
    /// document revision still matches `base_rev` and the displacement is non-trivial.
    pub fn finish(self, current_rev: u32) -> Result<Option<SceneOp>, WebErrorCode> {
        if current_rev != self.base_rev {
            return Err(WebErrorCode::Conflict);
        }
        let (dx, dy) = self.ghost_delta();
        if dx.abs() < 0.25 && dy.abs() < 0.25 {
            return Ok(None);
        }
        let delta = SceneDelta::new(dx, dy)?;
        Ok(Some(SceneOp::Move {
            target: self.target,
            delta,
        }))
    }
}
