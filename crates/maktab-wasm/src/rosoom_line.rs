//! What can be taken hold of on a connector of a diagram, told as Rosoom itself shows it.

use crate::rosoom::to_port;
use maktab_protocol::web::line::{
    LineEnd, LinePart, LineRoute, LinkPoint, MAX_LINE_LABELS, MAX_LINE_PLACES, MAX_LINK_POINTS,
    NEAR_PARTS,
};
use maktab_protocol::web::scene::{PortRef, ScenePoint, ScenePort, SceneRect, MAX_SUMMARY_NODES};
use rosoom_core::edit::{
    rotated_aabb, DiagramNode, DiagramPage, DiagramSession, Grip, Look, Port, RouteKind, Terminal,
};
use std::collections::{HashMap, HashSet};

type Point = (f32, f32);

/// How near the pointer comes to a shape or to one of its points, in pixels of the screen.
pub(crate) const GRAB_PX: f32 = 10.0;

/// An end of a connector as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineEndPlace {
    pub at: ScenePoint,
    /// The shape it is attached to.
    pub node: Option<u64>,
    /// It is fixed to a point of that shape.
    pub fixed: bool,
}

/// A shape that the end of a connector can go to.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkShape {
    /// The shape under the pointer.
    pub node: u64,
    /// The one that is attached then: the row, for a cell of a table.
    pub to: u64,
    /// Its points, and where they are on the page. The most important ones come first.
    pub points: Vec<(LinkPoint, ScenePoint)>,
}

/// What can be taken hold of on one connector.
#[derive(Clone, Debug, PartialEq)]
pub struct LineParts {
    pub page: u32,
    pub edge: u64,
    /// The start and the end.
    pub ends: [LineEndPlace; 2],
    /// Its corners, with both ends. A curve runs between them.
    pub path: Vec<ScenePoint>,
    /// The line as it is drawn.
    pub drawn: Vec<ScenePoint>,
    /// What is moved by dragging the line between two corners. Empty when it cannot be bent.
    pub spans: Vec<LinePart>,
    /// The parts that have a handle, and where.
    pub grips: Vec<(LinePart, ScenePoint)>,
    pub curved: bool,
    /// The shapes an end can go to, from the back to the front. A locked one is not here.
    pub shapes: Vec<LinkShape>,
    /// Where its labels are. There only the label is held, not the line.
    pub labels: Vec<SceneRect>,
}

impl LineParts {
    /// The shape an end is on, or would be.
    pub(crate) fn shape(&self, to: u64) -> Option<&LinkShape> {
        self.shapes.iter().find(|shape| shape.to == to)
    }
}

pub(crate) fn to_kind(route: LineRoute) -> RouteKind {
    match route {
        LineRoute::Straight => RouteKind::Straight,
        LineRoute::RightAngled => RouteKind::RightAngled,
        LineRoute::Curved => RouteKind::Curved,
    }
}

/// Is the page itself so dark that the dark ink of a plain line is hard to see on it?
fn is_dark(page: &DiagramPage) -> bool {
    let color = page.background.as_deref().and_then(|c| c.strip_prefix('#'));
    color
        .filter(|c| c.len() == 6)
        .and_then(|c| u32::from_str_radix(c, 16).ok())
        .is_some_and(|c| {
            let [_, r, g, b] = c.to_be_bytes().map(u32::from);
            r * 3 + g * 6 + b < 1000
        })
}

/// Connectors go to the row of a table, not to one of its cells.
fn held<'a>(page: &'a DiagramPage, node: &'a DiagramNode) -> &'a DiagramNode {
    let part = page.table_part(node.id).filter(|part| part.cell.is_some());
    part.and_then(|part| part.row)
        .and_then(|row| page.nodes.iter().find(|n| n.id == row))
        .unwrap_or(node)
}

fn gap(a: Point, b: Point) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The shape at `p`, or the nearest `open` one with its border within `reach`, by the rule of
/// the app: what is on top counts, and nothing below a locked shape is found.
pub(crate) fn over(
    session: &DiagramSession,
    index: usize,
    p: Point,
    reach: f32,
    open: impl Fn(&DiagramNode) -> bool,
) -> Option<&DiagramNode> {
    let page = session.pages().get(index)?;
    if let Some(id) = session.hit_test_node(index, p.0, p.1) {
        return page.nodes.iter().find(|n| n.id == id);
    }
    page.nodes
        .iter()
        .rev()
        .filter(|n| open(n))
        .filter_map(|n| {
            let b = rotated_aabb(n.bounds, n.rotation_deg);
            let inside = (
                p.0.clamp(b.x + b.w * 0.01, b.x + b.w * 0.99),
                p.1.clamp(b.y + b.h * 0.01, b.y + b.h * 0.99),
            );
            let gap = gap(p, inside);
            (gap <= reach + 0.01 * (b.w + b.h)).then_some((gap, n, inside))
        })
        .filter(|(_, n, (x, y))| session.hit_test_node(index, *x, *y) == Some(n.id))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, n, _)| n)
}

/// The start of a new connector.
pub(crate) fn start(session: &DiagramSession, from: &PortRef) -> Terminal {
    let page = session.pages().get(from.page as usize);
    let node = page.and_then(|page| page.nodes.iter().find(|n| n.id == from.node));
    let to = page.zip(node).map_or(from.node, |(p, n)| held(p, n).id);
    let port = to_port(from.port);
    // Lines leave a row at its sides.
    let is_open = to == from.node || matches!(port, Port::East | Port::West);
    Terminal::Node(to, if is_open { port } else { Port::Floating })
}

/// Where a new connector from `from` ends. `None`: there is nothing it can go to. At the
/// shape it comes from that is only another one of its points.
pub(crate) fn goal(session: &DiagramSession, from: &PortRef, to: &PortRef) -> Option<Terminal> {
    let ScenePort::Near { at, reach } = to.port else {
        return Some(Terminal::Node(to.node, to_port(to.port)));
    };
    let index = to.page as usize;
    let page = session.pages().get(index)?;
    let (p, reach) = ((at.x(), at.y()), reach as f32 / NEAR_PARTS);
    let node = held(page, over(session, index, p, reach, |n| !n.locked)?);
    let mut points = ports(node, is_row(page, node.id));
    // As many as can be told apart on the screen.
    let size = node.bounds.w.min(node.bounds.h) * GRAB_PX / reach.max(0.01);
    if size < 24.0 {
        points.clear();
    } else if size < 56.0 {
        points.truncate(4);
    }
    let port = points
        .into_iter()
        .map(|(port, at)| (gap(at, p), port))
        .filter(|(gap, _)| *gap <= reach)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(Port::Floating, |(_, port)| port);
    let back = matches!(start(session, from), Terminal::Node(id, first)
        if id == node.id && (port == first || [port, first].contains(&Port::Floating)));
    (!back).then_some(Terminal::Node(node.id, port))
}

/// A new connector with the look chosen last in this editor, or else the one Rosoom gives it:
/// a curve has a bright colour of its own, and on a dark page the other kinds take that over
/// from it. From one point of a shape to another it goes around the shape.
pub(crate) fn connect(
    session: &mut DiagramSession,
    page: usize,
    [from, to]: [Terminal; 2],
    kind: RouteKind,
    label: &str,
    chosen: Option<&Look>,
) -> anyhow::Result<u64> {
    let kind = match (from, to) {
        (Terminal::Node(a, _), Terminal::Node(b, _)) if a == b => RouteKind::RightAngled,
        _ => kind,
    };
    let dark = session.pages().get(page).filter(|p| is_dark(p));
    let bright = dark
        .filter(|_| kind != RouteKind::Curved)
        .map(|p| p.draft(0, from, to, RouteKind::Curved).look());
    session.draw_like(chosen.cloned().or(bright));
    let made = session.connect(page, 0, from, to, kind, label);
    session.draw_like(None);
    made
}

pub(crate) fn to_grip(part: LinePart) -> Grip {
    match part {
        LinePart::Bend(i) => Grip::Bend(i as usize),
        LinePart::Leg(i) => Grip::Leg(i as usize),
        LinePart::Segment { index, upright } => Grip::Segment(index as usize, upright),
    }
}

fn from_grip(grip: Grip) -> LinePart {
    match grip {
        Grip::Bend(i) => LinePart::Bend(i as u32),
        Grip::Leg(i) => LinePart::Leg(i as u32),
        Grip::Segment(i, upright) => LinePart::Segment {
            index: i as u32,
            upright,
        },
    }
}

/// The engine has names of its own for the middles of the sides.
fn link_port(at: LinkPoint) -> Port {
    let sides = [
        Port::North,
        Port::South,
        Port::East,
        Port::West,
        Port::Center,
    ];
    sides
        .into_iter()
        .find(|side| side.drawio_ratio() == (at.x(), at.y()))
        .unwrap_or(Port::Fraction(at.x().to_bits(), at.y().to_bits()))
}

pub(crate) fn to_terminal(end: LineEnd) -> Terminal {
    match end {
        LineEnd::Free(at) => Terminal::Point(at.x(), at.y()),
        LineEnd::On { node, at } => Terminal::Node(node, at.map_or(Port::Floating, link_port)),
    }
}

fn point((x, y): Point) -> Option<ScenePoint> {
    ScenePoint::new(x, y).ok()
}

fn is_row(page: &DiagramPage, id: u64) -> bool {
    let part = page.table_part(id);
    part.is_some_and(|part| part.row == Some(id))
}

/// The points of a shape a connector can be fixed to. Lines leave a row at its sides.
fn ports(node: &DiagramNode, is_row: bool) -> Vec<(Port, Point)> {
    let mut ports = node.connection_points();
    ports.retain(|(port, _)| !is_row || matches!(port, Port::East | Port::West));
    ports
}

fn link_points(node: &DiagramNode, is_row: bool) -> Vec<(LinkPoint, ScenePoint)> {
    ports(node, is_row)
        .into_iter()
        .filter_map(|(port, at)| {
            let (x, y) = port.drawio_ratio();
            Some((LinkPoint::new(x, y).ok()?, point(at)?))
        })
        .take(MAX_LINK_POINTS)
        .collect()
}

/// The shapes an end can go to, in the order they are drawn. A locked shape in a group or a
/// table that is not locked stands for that.
fn link_shapes(page: &DiagramPage) -> Vec<LinkShape> {
    let listed = || page.nodes.iter().take(MAX_SUMMARY_NODES);
    let mut open: Vec<u64> = listed().map(|node| node.id).collect();
    page.retain_open(&mut open);
    let open: HashSet<u64> = open.into_iter().collect();
    let nodes: HashMap<u64, &DiagramNode> = page.nodes.iter().map(|n| (n.id, n)).collect();
    let mut shapes = Vec::new();
    for node in listed() {
        let around = || {
            let id = page.open_around(node.id).filter(|id| open.contains(id))?;
            let around = *nodes.get(&id)?;
            (around.group || page.table_part(id).is_some()).then_some(around)
        };
        let open = if open.contains(&node.id) {
            Some(node)
        } else if node.locked && page.layers[node.layer].editable() && !page.is_hidden(node) {
            around()
        } else {
            None
        };
        let Some(open) = open else { continue };
        // A cell stands for its row.
        let row = page.table_part(open.id).and_then(|part| part.row);
        let to = row.and_then(|row| nodes.get(&row).copied()).unwrap_or(open);
        shapes.push(LinkShape {
            node: node.id,
            to: to.id,
            points: link_points(to, row == Some(to.id)),
        });
    }
    shapes
}

pub(crate) fn parts(page: &DiagramPage, index: u32, id: u64) -> Option<LineParts> {
    let edge = page.edges.iter().find(|edge| edge.id == id)?;
    if !page.open_lines().contains(&id) {
        return None;
    }
    let drawn = page.route(id)?.points;
    let end = |at: Option<&Point>, on: Option<(u64, Port)>| {
        Some(LineEndPlace {
            at: point(*at?)?,
            node: on.map(|(node, _)| node),
            fixed: on.is_some_and(|(_, port)| port != Port::Floating),
        })
    };
    let ends = [
        end(drawn.first(), edge.from_node)?,
        end(drawn.last(), edge.to_node)?,
    ];
    let corners = page.outline(edge);
    let path: Vec<ScenePoint> = corners.iter().filter_map(|at| point(*at)).collect();
    let mut grips = page.grips(id);
    // Too long to be told whole, it can still be moved by its shapes and its ends.
    let told = path.len() == corners.len() && path.len().max(grips.len()) <= MAX_LINE_PLACES;
    if !told {
        grips.clear();
    }
    // The engine says itself which part the middle of each stretch belongs to.
    let spans = corners
        .windows(2)
        .filter(|_| !grips.is_empty())
        .map(|w| {
            let middle = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
            page.grip_at(id, middle, 0.01).map(from_grip)
        })
        .collect::<Option<Vec<_>>>();
    // Under a label only the label can be held. A bend always shows.
    let labels: Vec<_> = page
        .label_spots()
        .into_iter()
        .filter(|spot| spot.edge == id)
        .map(|spot| spot.bounds)
        .collect();
    let grips = grips
        .into_iter()
        .filter(|(grip, (x, y))| {
            matches!(grip, Grip::Bend(_)) || !labels.iter().any(|label| label.contains(*x, *y))
        })
        .filter_map(|(grip, at)| Some((from_grip(grip), point(at)?)))
        .collect();
    let labels = labels
        .iter()
        .filter_map(|b| SceneRect::new(b.x, b.y, b.w, b.h).ok())
        .take(MAX_LINE_LABELS)
        .collect();
    Some(LineParts {
        page: index,
        edge: id,
        ends,
        path: if told { path } else { Vec::new() },
        drawn: drawn.iter().filter_map(|at| point(*at)).collect(),
        spans: spans.unwrap_or_default(),
        grips,
        curved: edge.curved,
        shapes: link_shapes(page),
        labels,
    })
}
