//! Accessible diagram outline and keyboard-only manipulation commands for Rosoom (`S01-06`).
//!
//! Keeps stable logical IDs across z-order changes and undo/redo, orphans deleted
//! targets, and provides keyboard alternatives for move, resize, rotate, z-order,
//! delete, and connect.

use maktab_protocol::web::scene::{
    DiagramPageSummary, SceneAngle, SceneDelta, SceneOp, SceneRect, SceneTarget,
};
use maktab_protocol::web::WebErrorCode;

/// Default keyboard nudge step in page CSS pixels.
pub const KEYBOARD_NUDGE_PX: f32 = 10.0;
/// Default keyboard resize step in page CSS pixels.
pub const KEYBOARD_RESIZE_PX: f32 = 10.0;
/// Default keyboard rotation step in clockwise degrees.
pub const KEYBOARD_ROTATE_DEG: f32 = 15.0;

/// One focusable entry in the accessible Rosoom diagram outline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutlineItem {
    pub target: SceneTarget,
    pub id: u64,
    pub is_edge: bool,
    pub label: String,
    pub rtl: bool,
    pub locked: bool,
}

fn text_is_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

/// Project a diagram page into focusable outline items keyed by stable logical IDs.
pub fn build_outline(page: &DiagramPageSummary) -> Vec<OutlineItem> {
    let mut items = Vec::with_capacity(page.nodes.len() + page.edges.len());
    for node in &page.nodes {
        items.push(OutlineItem {
            target: SceneTarget::Node {
                page: page.index,
                node: node.id,
            },
            id: node.id,
            is_edge: false,
            label: node.label.clone(),
            rtl: node.rtl.unwrap_or_else(|| text_is_rtl(&node.label)),
            locked: node.locked,
        });
    }
    for edge in &page.edges {
        items.push(OutlineItem {
            target: SceneTarget::Edge {
                page: page.index,
                edge: edge.id,
            },
            id: edge.id,
            is_edge: true,
            label: edge.label.clone(),
            rtl: edge.rtl.unwrap_or_else(|| text_is_rtl(&edge.label)),
            locked: false,
        });
    }
    items
}

pub fn nudge_node(
    page: &DiagramPageSummary,
    node_id: u64,
    dx: f32,
    dy: f32,
) -> Result<SceneOp, WebErrorCode> {
    let node = page
        .nodes
        .iter()
        .find(|n| n.id == node_id)
        .ok_or(WebErrorCode::Conflict)?;
    if node.locked {
        return Err(WebErrorCode::Permission);
    }
    Ok(SceneOp::Move {
        target: SceneTarget::Node {
            page: page.index,
            node: node_id,
        },
        delta: SceneDelta::new(dx, dy)?,
    })
}

pub fn resize_node_by(
    page: &DiagramPageSummary,
    node_id: u64,
    dw: f32,
    dh: f32,
) -> Result<SceneOp, WebErrorCode> {
    let node = page
        .nodes
        .iter()
        .find(|n| n.id == node_id)
        .ok_or(WebErrorCode::Conflict)?;
    if node.locked {
        return Err(WebErrorCode::Permission);
    }
    let next_w = (node.bounds.w() + dw).max(20.0);
    let next_h = (node.bounds.h() + dh).max(20.0);
    Ok(SceneOp::Resize {
        target: SceneTarget::Node {
            page: page.index,
            node: node_id,
        },
        bounds: SceneRect::new(node.bounds.x(), node.bounds.y(), next_w, next_h)?,
    })
}

pub fn rotate_node_by(
    page: &DiagramPageSummary,
    node_id: u64,
    delta_deg: f32,
) -> Result<SceneOp, WebErrorCode> {
    let node = page
        .nodes
        .iter()
        .find(|n| n.id == node_id)
        .ok_or(WebErrorCode::Conflict)?;
    if node.locked {
        return Err(WebErrorCode::Permission);
    }
    Ok(SceneOp::Rotate {
        target: SceneTarget::Node {
            page: page.index,
            node: node_id,
        },
        angle: SceneAngle::new(node.angle.degrees() + delta_deg)?,
    })
}
