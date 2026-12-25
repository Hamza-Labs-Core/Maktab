//! Rosoom connector port resolution, node creation, and single-page SVG export helpers (`S01-06`).

use crate::scene::{hit_test_rotated_rect, rotate_point};
use maktab_protocol::web::scene::{
    DiagramNodeKind, DiagramNodeSummary, DiagramPageSummary, DiagramSummary, PortRef, SceneOp,
    ScenePoint, ScenePort, SceneRect,
};
use maktab_protocol::web::WebErrorCode;

/// Compute the page-space anchor coordinates of `port` on a possibly rotated diagram node.
pub fn resolve_port_anchor(
    node: &DiagramNodeSummary,
    port: ScenePort,
) -> Result<ScenePoint, WebErrorCode> {
    let b = node.bounds;
    let raw = match port {
        ScenePort::North => (b.x() + b.w() * 0.5, b.y()),
        ScenePort::South => (b.x() + b.w() * 0.5, b.y() + b.h()),
        ScenePort::East => (b.x() + b.w(), b.y() + b.h() * 0.5),
        ScenePort::West => (b.x(), b.y() + b.h() * 0.5),
        ScenePort::Center => (b.x() + b.w() * 0.5, b.y() + b.h() * 0.5),
    };
    let center = (b.x() + b.w() * 0.5, b.y() + b.h() * 0.5);
    let deg = node.angle.degrees();
    let (x, y) = if deg.abs() > 0.01 {
        rotate_point(raw, center, deg)
    } else {
        raw
    };
    ScenePoint::new(x, y)
}

/// Find the closest port on `node` to `point` in page coordinates.
pub fn nearest_port(node: &DiagramNodeSummary, point: ScenePoint) -> ScenePort {
    let mut best = ScenePort::Center;
    let mut best_d2 = f32::INFINITY;
    for port in ScenePort::ALL {
        if let Ok(anchor) = resolve_port_anchor(node, port) {
            let dx = anchor.x() - point.x();
            let dy = anchor.y() - point.y();
            let d2 = dx * dx + dy * dy;
            if d2 < best_d2 {
                best_d2 = d2;
                best = port;
            }
        }
    }
    best
}

/// The topmost connector on `page` whose line passes within `reach` of `point`.
pub fn hit_test_page_edge(page: &DiagramPageSummary, point: ScenePoint, reach: f32) -> Option<u64> {
    let near = |a: ScenePoint, b: ScenePoint| {
        let (dx, dy) = (b.x() - a.x(), b.y() - a.y());
        let (px, py) = (point.x() - a.x(), point.y() - a.y());
        let len2 = dx * dx + dy * dy;
        let along = if len2 > 0.0 {
            ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (px - along * dx).hypot(py - along * dy) <= reach
    };
    page.edges
        .iter()
        .rev()
        .find(|e| e.points.windows(2).any(|line| near(line[0], line[1])))
        .map(|e| e.id)
}

/// Hit-test the topmost node on `page` at page-space `point` (rotation-aware).
pub fn hit_test_page_node(page: &DiagramPageSummary, point: ScenePoint) -> Option<u64> {
    page.nodes
        .iter()
        .rev()
        .find(|n| hit_test_rotated_rect(point, n.bounds, n.angle.degrees()))
        .map(|n| n.id)
}

/// Build a connector mutation after validating both endpoint nodes exist on the same page.
pub fn build_connect_op(
    page: &DiagramPageSummary,
    from: PortRef,
    to: PortRef,
    orthogonal: bool,
    label: String,
) -> Result<SceneOp, WebErrorCode> {
    if from.page != page.index || to.page != page.index {
        return Err(WebErrorCode::Conflict);
    }
    let has_from = page.nodes.iter().any(|n| n.id == from.node);
    let has_to = page.nodes.iter().any(|n| n.id == to.node);
    if !has_from || !has_to {
        return Err(WebErrorCode::Conflict);
    }
    Ok(SceneOp::Connect {
        from,
        to,
        orthogonal,
        label,
    })
}

/// Build a node creation op placed near an uncluttered cascade position on `page`.
pub fn create_node_op(
    page: &DiagramPageSummary,
    kind: DiagramNodeKind,
    label: String,
    rtl: Option<bool>,
) -> Result<SceneOp, WebErrorCode> {
    let idx = page.nodes.len() as f32;
    let x = 80.0 + (idx % 6.0) * 180.0;
    let y = 80.0 + (idx / 6.0).floor() * 110.0;
    Ok(SceneOp::AddNode {
        page: page.index,
        kind,
        bounds: SceneRect::new(x, y, 160.0, 80.0)?,
        label,
        rtl,
    })
}

/// Single-page SVG export is offered only for editable Rosoom sessions with at least one page.
pub fn can_export_single_page_svg(summary: &DiagramSummary) -> bool {
    summary.editable && !summary.pages.is_empty()
}
