//! Layers, pools with lanes, and arranging the shapes of a page.

use crate::rosoom::map_rosoom_err;
use maktab_protocol::web::studio::{
    clipped, Arrange, LaneView, LayerView, LayersView, PoolView, StudioEdit, MAX_STUDIO_CHOICES,
    MAX_STUDIO_ITEMS, MAX_STUDIO_NAME_BYTES, MAX_STUDIO_TEXT_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use rosoom_core::edit::{DiagramPage, DiagramSession, Layer, PoolText};
use rosoom_core::layout::Layout;
use rosoom_core::Box2;

/// Space between a new pool and what is on the page.
const POOL_GAP: f32 = 40.0;

/// The page and the layer that new shapes go on. Other pages use their first layer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ActiveLayer {
    page: usize,
    layer: usize,
}

impl ActiveLayer {
    /// The active layer of `page`. An undo can have taken it away.
    pub(crate) fn on(self, session: &DiagramSession, page: usize) -> usize {
        let layers = session.pages().get(page).map_or(0, |p| p.layers.len());
        if self.page == page && self.layer < layers {
            self.layer
        } else {
            0
        }
    }

    pub(crate) fn hash(self, buf: &mut Vec<u8>) {
        buf.extend_from_slice(&(self.page as u32).to_le_bytes());
        buf.extend_from_slice(&(self.layer as u32).to_le_bytes());
    }
}

const fn to_layout(by: Arrange) -> Layout {
    match by {
        Arrange::TopDown => Layout::TopDown,
        Arrange::LeftToRight => Layout::LeftToRight,
        Arrange::RightToLeft => Layout::RightToLeft,
        Arrange::Tree => Layout::Tree,
        Arrange::Organization => Layout::Organization,
        Arrange::Circle => Layout::Circle,
        Arrange::Organic => Layout::Organic,
        Arrange::MindMap => Layout::MindMap,
        Arrange::Compact => Layout::Compact,
    }
}

fn short(text: &str) -> String {
    clipped(text, MAX_STUDIO_NAME_BYTES)
}

/// The room one answer has for lists. When it is used up, the rest is left out.
struct Room {
    left: usize,
    /// Something was left out.
    more: bool,
}

impl Room {
    fn fits(&mut self, name: &str) -> bool {
        // The other parts of an entry are never more than this.
        let rest = self.left.checked_sub(name.len() + 20);
        self.left = rest.unwrap_or(0);
        self.more |= rest.is_none();
        rest.is_some()
    }
}

fn pools_of(page: &DiagramPage, room: &mut Room) -> Vec<PoolView> {
    let mut pools = Vec::new();
    for node in &page.nodes {
        let is_pool = page
            .pool_part(node.id)
            .is_some_and(|part| part.lane.is_none());
        if !is_pool {
            continue;
        }
        let name = short(&node.label);
        if pools.len() >= MAX_STUDIO_CHOICES || !room.fits(&name) {
            room.more = true;
            break;
        }
        let down = page.pool_part(node.id).is_some_and(|part| part.down);
        let lanes = page.pool_lanes(node.id);
        let is_long = lanes.len() > MAX_STUDIO_CHOICES;
        let lanes = lanes
            .into_iter()
            .take(MAX_STUDIO_CHOICES)
            .filter_map(|id| page.nodes.iter().find(|lane| lane.id == id))
            .map(|lane| LaneView {
                id: lane.id,
                name: short(&lane.label),
                size: if down { lane.bounds.h } else { lane.bounds.w }.round() as u32,
            })
            .take_while(|lane| room.fits(&lane.name))
            .collect();
        room.more |= is_long;
        pools.push(PoolView {
            id: node.id,
            name,
            down,
            lanes,
        });
    }
    pools
}

/// What the layers panel shows of `page`.
pub(crate) fn view(
    session: &DiagramSession,
    page: u32,
    active: ActiveLayer,
) -> Result<LayersView, WebErrorCode> {
    let index = page as usize;
    let shown = session.pages().get(index).ok_or(WebErrorCode::Conflict)?;
    let mut room = Room {
        left: MAX_STUDIO_TEXT_BYTES,
        more: false,
    };
    let layers: Vec<LayerView> = shown
        .layers
        .iter()
        .enumerate()
        .take(MAX_STUDIO_ITEMS)
        .map(|(at, layer)| {
            let nodes = shown.nodes.iter().filter(|node| node.layer == at).count();
            let edges = shown.edges.iter().filter(|edge| edge.layer == at).count();
            LayerView {
                name: short(&layer.name),
                hidden: layer.hidden,
                locked: layer.locked,
                items: (nodes + edges) as u32,
            }
        })
        .take_while(|layer| room.fits(&layer.name))
        .collect();
    room.more |= shown.layers.len() > MAX_STUDIO_ITEMS;
    let pools = pools_of(shown, &mut room);
    Ok(LayersView {
        page,
        active: active.on(session, index) as u16,
        layers,
        pools,
        more: room.more,
    })
}

fn failed(error: impl std::fmt::Display) -> WebErrorCode {
    map_rosoom_err(&error)
}

/// Do one change of the panel. Gives what is selected after it. A refused change leaves
/// the diagram as it was.
pub(crate) fn apply(
    session: &mut DiagramSession,
    edit: &StudioEdit,
    active: &mut ActiveLayer,
) -> Result<Option<u64>, WebErrorCode> {
    match edit {
        StudioEdit::LayerAdd { page, name } => {
            let page = *page as usize;
            let count = session
                .pages()
                .get(page)
                .ok_or(WebErrorCode::Conflict)?
                .layers
                .len();
            if count >= MAX_STUDIO_ITEMS {
                return Err(WebErrorCode::Limit);
            }
            let layer = Layer {
                name: name.trim().to_owned(),
                hidden: false,
                locked: false,
            };
            session.change_layer(page, count, layer).map_err(failed)?;
            *active = ActiveLayer { page, layer: count };
            Ok(None)
        }
        StudioEdit::LayerChange {
            page,
            layer,
            name,
            hidden,
            locked,
        } => {
            let (page, index) = (*page as usize, usize::from(*layer));
            let old = session
                .pages()
                .get(page)
                .and_then(|shown| shown.layers.get(index))
                .ok_or(WebErrorCode::Conflict)?;
            if (old.name.as_str(), old.hidden, old.locked) == (name.as_str(), *hidden, *locked) {
                return Err(WebErrorCode::Unchanged);
            }
            let next = Layer {
                name: name.clone(),
                hidden: *hidden,
                locked: *locked,
            };
            session.change_layer(page, index, next).map_err(failed)?;
            Ok(None)
        }
        StudioEdit::LayerActive { page, layer } => {
            let (page, layer) = (*page as usize, usize::from(*layer));
            let is_open = session
                .pages()
                .get(page)
                .and_then(|shown| shown.layers.get(layer))
                .ok_or(WebErrorCode::Conflict)?
                .editable();
            if !is_open {
                return Err(WebErrorCode::Permission);
            }
            if active.on(session, page) == layer {
                return Err(WebErrorCode::Unchanged);
            }
            *active = ActiveLayer { page, layer };
            Ok(None)
        }
        StudioEdit::PoolInsert {
            page,
            x,
            y,
            title,
            lanes,
            down,
            rtl,
        } => {
            let page = *page as usize;
            let shown = session.pages().get(page).ok_or(WebErrorCode::Conflict)?;
            let at = if (*x, *y) == (0, 0) {
                let below = shown
                    .nodes
                    .iter()
                    .map(|node| node.bounds.y + node.bounds.h)
                    .fold(0.0, f32::max);
                (POOL_GAP, below + POOL_GAP)
            } else {
                (*x as f32, *y as f32)
            };
            let names: Vec<&str> = lanes.iter().map(String::as_str).collect();
            let text = PoolText {
                title,
                lanes: &names,
                down: *down,
                rtl: *rtl,
            };
            let layer = active.on(session, page);
            session
                .insert_pool(page, layer, at, &text)
                .map(Some)
                .map_err(failed)
        }
        StudioEdit::LaneAdd { page, part, name } => session
            .add_lane(*page as usize, *part, true, name)
            .map(Some)
            .map_err(failed),
        StudioEdit::LaneSize { page, lane, size } => {
            let page = *page as usize;
            let shown = session.pages().get(page).ok_or(WebErrorCode::Conflict)?;
            let down = shown
                .pool_part(*lane)
                .filter(|part| part.lane == Some(*lane))
                .ok_or(WebErrorCode::Conflict)?
                .down;
            let old = shown
                .nodes
                .iter()
                .find(|node| node.id == *lane)
                .ok_or(WebErrorCode::Conflict)?
                .bounds;
            let size = *size as f32;
            let next = if down {
                Box2::new(old.x, old.y, old.w, size)
            } else {
                Box2::new(old.x, old.y, size, old.h)
            };
            if (next.w, next.h) == (old.w, old.h) {
                return Err(WebErrorCode::Unchanged);
            }
            session.resize_node(page, *lane, next).map_err(failed)?;
            Ok(Some(*lane))
        }
        StudioEdit::Arrange { page, by } => {
            let moved = session
                .arrange_nodes(*page as usize, to_layout(*by), &[])
                .map_err(failed)?;
            if moved {
                Ok(None)
            } else {
                Err(WebErrorCode::Unchanged)
            }
        }
        _ => Err(WebErrorCode::Unsupported),
    }
}
