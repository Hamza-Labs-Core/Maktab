//! Slide sorter, hidden-slide filtering, and keyboard/pointer shape manipulation for Shara2e7 (`S01-06`).

use crate::scene::{hit_test_diagonal, hit_test_rotated_rect};
use maktab_protocol::web::scene::{
    DeckSummary, SceneAngle, SceneDelta, SceneOp, ScenePoint, SceneRect, SceneTarget, SlideDetail,
    SlideLayout, SlideShapeKind, SlideShapeSummary,
};
use maktab_protocol::web::WebErrorCode;

/// Return the ordered list of visible (non-hidden) `SlideId`s for presentation mode.
pub fn visible_slide_sequence(summary: &DeckSummary) -> Vec<u64> {
    summary
        .slides
        .iter()
        .filter(|s| !s.hidden)
        .map(|s| s.id)
        .collect()
}

pub fn move_slide_earlier(summary: &DeckSummary, slide_id: u64) -> Option<SceneOp> {
    let idx = summary.slides.iter().position(|s| s.id == slide_id)?;
    if idx == 0 {
        return None;
    }
    Some(SceneOp::MoveSlide {
        slide: slide_id,
        to_index: (idx - 1) as u32,
    })
}

pub fn move_slide_later(summary: &DeckSummary, slide_id: u64) -> Option<SceneOp> {
    let idx = summary.slides.iter().position(|s| s.id == slide_id)?;
    if idx + 1 >= summary.slides.len() {
        return None;
    }
    Some(SceneOp::MoveSlide {
        slide: slide_id,
        to_index: (idx + 1) as u32,
    })
}

pub fn toggle_slide_hidden(summary: &DeckSummary, slide_id: u64) -> Option<SceneOp> {
    let slide = summary.slides.iter().find(|s| s.id == slide_id)?;
    Some(SceneOp::SetSlideHidden {
        slide: slide_id,
        hidden: !slide.hidden,
    })
}

pub fn delete_slide_if_allowed(summary: &DeckSummary, slide_id: u64) -> Option<SceneOp> {
    if summary.slides.len() <= 1 || summary.slides.iter().all(|s| s.id != slide_id) {
        return None;
    }
    Some(SceneOp::DeleteSlide { slide: slide_id })
}

pub fn add_slide_after(after_slide: Option<u64>, layout: SlideLayout, rtl: bool) -> SceneOp {
    SceneOp::AddSlide {
        after_slide,
        layout,
        rtl,
    }
}

/// The topmost shape on `detail` at `point`. A line, such as a connector, is taken close
/// to it and not in the rest of its box. Where no shape is, a line within `reach` is.
pub fn hit_test_slide_shape(detail: &SlideDetail, point: ScenePoint, reach: f32) -> Option<u64> {
    let top = |hit: &dyn Fn(&SlideShapeSummary) -> bool| {
        let mut shapes = detail.shapes.iter().rev();
        shapes.find(|sh| hit(sh)).map(|sh| sh.id)
    };
    let on_line = |sh: &SlideShapeSummary, reach: f32| {
        let rises = sh.line?;
        let turned = (sh.bounds, sh.angle.degrees());
        Some(hit_test_diagonal(point, turned, rises, reach))
    };
    top(&|sh| {
        // Most lines end at a shape, which is not to lose its edge to them.
        on_line(sh, reach / 3.0)
            .unwrap_or_else(|| hit_test_rotated_rect(point, sh.bounds, sh.angle.degrees()))
    })
    .or_else(|| top(&|sh| on_line(sh, reach) == Some(true)))
}

pub fn add_shape_on_slide(
    slide_id: u64,
    existing_shape_count: usize,
    kind: SlideShapeKind,
    text: String,
    rtl: bool,
) -> Result<SceneOp, WebErrorCode> {
    let idx = existing_shape_count as f32;
    let x = 80.0 + (idx % 4.0) * 180.0;
    let y = 120.0 + (idx / 4.0).floor() * 100.0;
    Ok(SceneOp::AddSlideShape {
        slide: slide_id,
        kind,
        bounds: SceneRect::new(x, y, 220.0, 90.0)?,
        text,
        rtl,
    })
}

pub fn nudge_shape(
    detail: &SlideDetail,
    shape_id: u64,
    dx: f32,
    dy: f32,
) -> Result<SceneOp, WebErrorCode> {
    if detail.shapes.iter().all(|s| s.id != shape_id) {
        return Err(WebErrorCode::Conflict);
    }
    Ok(SceneOp::Move {
        target: SceneTarget::Shape {
            slide: detail.id,
            shape: shape_id,
        },
        delta: SceneDelta::new(dx, dy)?,
    })
}

pub fn resize_shape_by(
    detail: &SlideDetail,
    shape_id: u64,
    dw: f32,
    dh: f32,
) -> Result<SceneOp, WebErrorCode> {
    let shape = detail
        .shapes
        .iter()
        .find(|s| s.id == shape_id)
        .ok_or(WebErrorCode::Conflict)?;
    let next_w = (shape.bounds.w() + dw).max(24.0);
    let next_h = (shape.bounds.h() + dh).max(24.0);
    Ok(SceneOp::Resize {
        target: SceneTarget::Shape {
            slide: detail.id,
            shape: shape_id,
        },
        bounds: SceneRect::new(shape.bounds.x(), shape.bounds.y(), next_w, next_h)?,
    })
}

pub fn rotate_shape_by(
    detail: &SlideDetail,
    shape_id: u64,
    delta_deg: f32,
) -> Result<SceneOp, WebErrorCode> {
    let shape = detail
        .shapes
        .iter()
        .find(|s| s.id == shape_id)
        .ok_or(WebErrorCode::Conflict)?;
    Ok(SceneOp::Rotate {
        target: SceneTarget::Shape {
            slide: detail.id,
            shape: shape_id,
        },
        angle: SceneAngle::new(shape.angle.degrees() + delta_deg)?,
    })
}
