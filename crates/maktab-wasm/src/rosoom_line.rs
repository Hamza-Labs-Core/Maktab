//! What can be taken hold of on a connector of a diagram, told as Rosoom itself shows it.

use maktab_protocol::web::line::{
    LineEnd, LineEndPlace, LinePart, LineParts, LineRoute, LinkPoint, LinkShape, MAX_LINE_PLACES,
    MAX_LINK_POINTS,
};
use maktab_protocol::web::scene::{ScenePoint, MAX_SUMMARY_NODES};
use rosoom_core::edit::{
    DiagramNode, DiagramPage, DiagramSession, Grip, Port, RouteKind, Terminal,
};
use std::collections::{HashMap, HashSet};

type Point = (f32, f32);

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

/// A new connector with the look Rosoom gives it. A curve has a bright colour of its own,
/// and on a dark page the other kinds take that over from it.
pub(crate) fn connect(
    session: &mut DiagramSession,
    page: usize,
    [from, to]: [Terminal; 2],
    kind: RouteKind,
    label: &str,
) -> anyhow::Result<u64> {
    let dark = session.pages().get(page).filter(|p| is_dark(p));
    let bright = dark
        .filter(|_| kind != RouteKind::Curved)
        .map(|p| p.draft(0, from, to, RouteKind::Curved).look());
    session.draw_like(bright);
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
fn to_port(at: LinkPoint) -> Port {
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
        LineEnd::On { node, at } => Terminal::Node(node, at.map_or(Port::Floating, to_port)),
    }
}

fn point((x, y): Point) -> Option<ScenePoint> {
    ScenePoint::new(x, y).ok()
}

/// The points of a shape a connector can be fixed to. Lines leave a row at its sides.
fn link_points(node: &DiagramNode, is_row: bool) -> Vec<(LinkPoint, ScenePoint)> {
    node.connection_points()
        .into_iter()
        .filter(|(port, _)| !is_row || matches!(port, Port::East | Port::West))
        .filter_map(|(port, at)| {
            let (x, y) = port.drawio_ratio();
            Some((LinkPoint::new(x, y).ok()?, point(at)?))
        })
        .take(MAX_LINK_POINTS)
        .collect()
}

/// The shapes that are seen and not locked, in the order they are drawn.
fn link_shapes(page: &DiagramPage) -> Vec<LinkShape> {
    let listed = || page.nodes.iter().take(MAX_SUMMARY_NODES);
    let mut open: Vec<u64> = listed().map(|node| node.id).collect();
    page.retain_open(&mut open);
    let open: HashSet<u64> = open.into_iter().collect();
    let nodes: HashMap<u64, &DiagramNode> = page.nodes.iter().map(|n| (n.id, n)).collect();
    listed()
        .filter(|node| open.contains(&node.id))
        .map(|node| {
            let part = page.table_part(node.id);
            // A cell stands for its row.
            let row = part.and_then(|part| part.row);
            let to = row.and_then(|row| nodes.get(&row)).unwrap_or(&node);
            LinkShape {
                node: node.id,
                to: to.id,
                points: link_points(to, row == Some(to.id)),
            }
        })
        .collect()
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
    Some(LineParts {
        page: index,
        edge: id,
        ends,
        path: if told { path } else { Vec::new() },
        spans: spans.unwrap_or_default(),
        grips,
        curved: edge.curved,
        shapes: link_shapes(page),
    })
}
