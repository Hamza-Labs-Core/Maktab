//! Diagrams (`.drawio`) with the Rosoom engine.
use super::{
    decode, encode, invalid, locked, missing, not_kept, too_large, unit, unreadable, unsupported,
    Hits, Reply,
};
use maktab_protocol::agents::{
    hex_color, parse_hex_color, AgentError, AgentErrorCode, Axis, ChangeEffect, CommentTarget,
    DocumentItem, EngineEdit, PartRange, RevertStep, RosoomMutation, RosoomSeed, RosoomStylePatch,
    RosoomStyleTarget, StylePatch, TargetPath, UnitChange, UnitDigest,
};
use rosoom_core::{
    edit::{
        Cell, DiagramEdge, DiagramNode, DiagramPage, DiagramSession, Layer, NodeKind, Order, Port,
        RouteKind, Terminal,
    },
    write::write_drawio,
    Box2,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

/// The most bytes of a label that the engine reads back.
const MAX_LABEL: usize = 4_096;
/// Longest copy of a deleted shape or connector that undo keeps.
const MAX_COPY: usize = 4 * 1024 * 1024;

const KINDS: [(&str, NodeKind); 7] = [
    ("rectangle", NodeKind::Rectangle),
    ("rounded_rectangle", NodeKind::RoundedRect),
    ("ellipse", NodeKind::Ellipse),
    ("diamond", NodeKind::Diamond),
    ("cylinder", NodeKind::Cylinder),
    ("parallelogram", NodeKind::Parallelogram),
    ("text_box", NodeKind::TextBox),
];
const ARROWS: [&str; 6] = ["none", "classic", "block", "open", "oval", "diamond"];

/// What undo needs to put a place back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Before {
    Style(String),
    Label { text: String, rtl: Option<bool> },
    Bounds([f32; 4]),
    Shape(OldShape),
    Line(OldLine),
}

/// A deleted shape, as the editor copies it, and the connector ends that were on it.
#[derive(Serialize, Deserialize)]
struct OldShape {
    copy: String,
    layer: usize,
    ends: Vec<OldEnd>,
}

#[derive(Serialize, Deserialize)]
struct OldEnd {
    line: usize,
    start: bool,
    port: Option<(f32, f32)>,
    /// Where the end was left on the page.
    at: (f32, f32),
    style: String,
}

/// A deleted connector.
#[derive(Serialize, Deserialize)]
struct OldLine {
    copy: String,
    layer: usize,
    ends: [Option<Joined>; 2],
    style: Option<String>,
    /// The editor finds its bends.
    routed: bool,
}

/// The shape that a deleted connector was on.
#[derive(Serialize, Deserialize)]
struct Joined {
    shape: usize,
    shapes: usize,
    label: String,
    port: Option<(f32, f32)>,
}

/// The engine's own words are not for agents, because they may name what is in the file.
fn done<T, E>(result: Result<T, E>) -> Reply<T> {
    result.map_err(|_| unsupported("the diagram can't take this change"))
}

fn lost() -> AgentError {
    AgentErrorCode::NotReversible.into()
}

fn open(bytes: &[u8]) -> Reply<DiagramSession> {
    DiagramSession::from_drawio(bytes).map_err(|_| unreadable())
}

fn open_to_edit(bytes: &[u8]) -> Reply<DiagramSession> {
    let session = open(bytes)?;
    if session.locked() {
        return Err(locked("the diagram is locked"));
    }
    if session.import_simplified() {
        return Err(unsupported(
            "a part of this diagram can't be kept when it is saved again",
        ));
    }
    Ok(session)
}

/// The shapes in the order of the file, where a holder comes before what it holds.
fn shapes(page: &DiagramPage) -> Vec<&DiagramNode> {
    let known: HashMap<u64, &DiagramNode> = page.nodes.iter().map(|n| (n.id, n)).collect();
    let mut seen = HashSet::new();
    let mut order = Vec::with_capacity(page.nodes.len());
    for node in &page.nodes {
        let mut line = Vec::new();
        let mut next = Some(node);
        while let Some(node) = next {
            if !seen.insert(node.id) {
                break;
            }
            line.push(node);
            next = node.group_id.and_then(|id| known.get(&id).copied());
        }
        order.extend(line.into_iter().rev());
    }
    order
}

/// The place of each shape in that order.
fn places(page: &DiagramPage) -> HashMap<u64, usize> {
    let nodes = shapes(page).into_iter().enumerate();
    nodes.map(|(place, node)| (node.id, place)).collect()
}

/// The label of a connector and the further ones on it.
fn labels(edge: &DiagramEdge) -> impl Iterator<Item = &str> {
    let more = edge.labels.iter().map(|label| label.text.as_str());
    std::iter::once(edge.label.as_str())
        .chain(more)
        .filter(|text| !text.is_empty())
}

/// The words of a diagram and what its connectors join, to compare two states of it.
fn words(session: &DiagramSession) -> Vec<(String, Vec<String>)> {
    session
        .pages()
        .iter()
        .map(|page| {
            let places = places(page);
            let place = |end: Option<(u64, Port)>| end.and_then(|(id, _)| places.get(&id));
            let nodes = shapes(page).into_iter();
            let mut words: Vec<String> = nodes.map(|node| node.label.clone()).collect();
            for edge in &page.edges {
                let ends = (place(edge.from_node), place(edge.to_node));
                let text: Vec<&str> = labels(edge).collect();
                words.push(format!("{ends:?} {}", text.join("\n")));
            }
            (page.name.clone(), words)
        })
        .collect()
}

/// Write, read back and compare.
fn save(session: &DiagramSession) -> Reply<Vec<u8>> {
    let bytes = done(write_drawio(session))?.into_bytes();
    let back = open(&bytes)?;
    if !back.import_simplified() && words(session) == words(&back) {
        Ok(bytes)
    } else {
        Err(not_kept())
    }
}

fn page_path(page: usize) -> TargetPath {
    TargetPath::new(Axis::Page, page as u32)
}

fn node_path(page: usize, node: usize) -> TargetPath {
    page_path(page).at(Axis::Node, node as u32)
}

fn edge_path(page: usize, edge: usize) -> TargetPath {
    page_path(page).at(Axis::Edge, edge as u32)
}

fn sheet(session: &DiagramSession, page: usize) -> Reply<&DiagramPage> {
    let page = session.pages().get(page);
    page.ok_or_else(|| missing("there is no such page"))
}

fn node_at(page: &DiagramPage, id: u64) -> Reply<(usize, &DiagramNode)> {
    shapes(page)
        .into_iter()
        .enumerate()
        .find(|(_, node)| node.id == id)
        .ok_or_else(|| missing("there is no such shape"))
}

fn edge_at(page: &DiagramPage, id: u64) -> Reply<(usize, &DiagramEdge)> {
    let mut edges = page.edges.iter().enumerate();
    edges
        .find(|(_, edge)| edge.id == id)
        .ok_or_else(|| missing("there is no such connector"))
}

fn check_open(page: &DiagramPage, layer: usize, is_locked: bool) -> Reply<()> {
    if is_locked || !page.layers.get(layer).is_some_and(Layer::editable) {
        return Err(locked("it is locked, or its layer is locked or hidden"));
    }
    Ok(())
}

/// The layer new things go on.
fn open_layer(page: &DiagramPage) -> Reply<usize> {
    let layer = page.layers.iter().position(Layer::editable);
    layer.ok_or_else(|| locked("every layer is locked or hidden"))
}

/// The places of the shapes a connector joins.
fn joined(at: usize, places: &HashMap<u64, usize>, edge: &DiagramEdge) -> Vec<TargetPath> {
    let ends = [edge.from_node, edge.to_node].into_iter().flatten();
    let places: BTreeSet<usize> = ends
        .filter_map(|(id, _)| places.get(&id).copied())
        .collect();
    places
        .into_iter()
        .map(|place| node_path(at, place))
        .collect()
}

fn clean(label: &str) -> Reply<String> {
    if label.len() > MAX_LABEL {
        return Err(too_large());
    }
    Ok(label.replace("\r\n", "\n").replace('\r', "\n"))
}

fn node_kind(name: &str) -> Reply<NodeKind> {
    let known = KINDS.iter().find(|(n, _)| *n == name);
    known.map(|(_, kind)| *kind).ok_or_else(|| {
        invalid(
            "kind is rectangle, rounded_rectangle, ellipse, diamond, cylinder, parallelogram or \
             text_box",
        )
    })
}

fn route(name: Option<&str>) -> Reply<RouteKind> {
    match name {
        None | Some("right_angled") => Ok(RouteKind::RightAngled),
        Some("straight") => Ok(RouteKind::Straight),
        Some("curved") => Ok(RouteKind::Curved),
        Some(_) => Err(invalid("route is right_angled, straight or curved")),
    }
}

fn bounds(x: f32, y: f32, w: f32, h: f32) -> Reply<Box2> {
    let sizes = [x, y, w, h];
    let fits = sizes.iter().all(|v| v.is_finite() && v.abs() <= 50_000.0);
    if !fits || w <= 0.0 || h <= 0.0 {
        return Err(invalid("the size or place is out of range"));
    }
    Ok(Box2 { x, y, w, h })
}

const fn sides(bounds: Box2) -> [f32; 4] {
    [bounds.x, bounds.y, bounds.w, bounds.h]
}

fn page_name(name: &str) -> Reply<&str> {
    let name = name.trim();
    if name.is_empty() || name.len() > 128 {
        return Err(invalid("the page name is empty or too long"));
    }
    Ok(name)
}

/// A place on the border of a shape, or `None` for an end that finds its own place.
fn ratio(port: Port) -> Option<(f32, f32)> {
    (port != Port::Floating).then(|| port.drawio_ratio())
}

fn port(at: Option<(f32, f32)>) -> Port {
    let Some((x, y)) = at else {
        return Port::Floating;
    };
    let named = [
        Port::North,
        Port::South,
        Port::East,
        Port::West,
        Port::Center,
    ];
    let named = named.into_iter().find(|port| port.drawio_ratio() == (x, y));
    named.unwrap_or(Port::Fraction(x.to_bits(), y.to_bits()))
}

fn add_node(
    session: &mut DiagramSession,
    page: usize,
    kind: &str,
    area: Box2,
    label: &str,
) -> Reply<u64> {
    let layer = open_layer(sheet(session, page)?)?;
    done(session.insert_node(page, layer, node_kind(kind)?, area, clean(label)?))
}

fn connect(
    session: &mut DiagramSession,
    page: usize,
    ends: [u64; 2],
    label: &str,
    kind: RouteKind,
) -> Reply<()> {
    let layer = open_layer(sheet(session, page)?)?;
    let [from, to] = ends.map(|id| (id, Port::Floating));
    let kind = (kind == RouteKind::RightAngled, kind == RouteKind::Curved);
    done(session.insert_edge(page, layer, from, to, kind, clean(label)?))?;
    Ok(())
}

pub(super) fn create(seed: &RosoomSeed) -> Reply<Vec<u8>> {
    if seed.pages.len() > 64 {
        return Err(too_large());
    }
    let mut session = done(DiagramSession::new_blank(1_200.0, 800.0))?;
    for (at, page) in seed.pages.iter().enumerate() {
        let name = page_name(&page.name)?;
        let size = bounds(0.0, 0.0, page.width, page.height)?;
        if at == 0 {
            session = done(DiagramSession::new_blank(size.w, size.h))?;
            done(session.rename_page(0, name))?;
        } else {
            done(session.add_page(name, size.w, size.h))?;
        }
        let mut ids = Vec::with_capacity(page.nodes.len());
        for node in &page.nodes {
            let area = bounds(node.x, node.y, node.width, node.height)?;
            ids.push(add_node(&mut session, at, &node.kind, area, &node.label)?);
        }
        for edge in &page.edges {
            let end = |index: u32| {
                let id = ids.get(index as usize).copied();
                id.ok_or_else(|| invalid("a connector joins a shape that isn't there"))
            };
            let ends = [end(edge.from_node)?, end(edge.to_node)?];
            let kind = route(edge.route.as_deref())?;
            let label = edge.label.as_deref().unwrap_or_default();
            connect(&mut session, at, ends, label, kind)?;
        }
    }
    save(&session)
}

fn page_item(at: usize, page: &DiagramPage) -> DocumentItem {
    let mut item = DocumentItem::new(page_path(at), "page", page.name.as_str());
    item.size = Some((page.width, page.height));
    item
}

pub(super) fn outline(bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
    let session = open(bytes)?;
    let pages = session.pages().iter().enumerate();
    Ok(pages.map(|(at, page)| page_item(at, page)).collect())
}

pub(super) fn read(bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
    let PartRange::Page { page_index } = part else {
        return Err(invalid("read one page of this diagram"));
    };
    let session = open(bytes)?;
    let at = *page_index as usize;
    let Some(page) = session.pages().get(at) else {
        return Ok(Vec::new());
    };
    let mut items = vec![page_item(at, page)];
    for (place, node) in shapes(page).into_iter().enumerate() {
        let mut item = DocumentItem::new(node_path(at, place), "node", node.label.as_str());
        item.id = Some(node.id);
        item.bounds = Some(sides(node.bounds));
        items.push(item);
    }
    for (place, edge) in page.edges.iter().enumerate() {
        let text: Vec<&str> = labels(edge).collect();
        let mut item = DocumentItem::new(edge_path(at, place), "edge", text.join("\n"));
        item.id = Some(edge.id);
        let ends = [edge.from_node, edge.to_node].into_iter().flatten();
        item.joins = ends.map(|(id, _)| id).collect();
        items.push(item);
    }
    Ok(items)
}

pub(super) fn search(bytes: &[u8], hits: &mut Hits) -> Reply<()> {
    let session = open(bytes)?;
    for (at, page) in session.pages().iter().enumerate() {
        hits.look_in(&page_path(at), &page.name);
        for (place, node) in shapes(page).into_iter().enumerate() {
            hits.look_in(&node_path(at, place), &node.label);
        }
        for (place, edge) in page.edges.iter().enumerate() {
            let text: Vec<&str> = labels(edge).collect();
            hits.look_in(&edge_path(at, place), &text.join("\n"));
        }
    }
    Ok(())
}

pub(super) fn locate(bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
    let session = open(bytes)?;
    match target {
        CommentTarget::Node {
            page_index,
            node_id,
        } => {
            let at = *page_index as usize;
            let (place, _) = node_at(sheet(&session, at)?, *node_id)?;
            Ok(node_path(at, place))
        }
        CommentTarget::Edge {
            page_index,
            edge_id,
        } => {
            let at = *page_index as usize;
            let (place, _) = edge_at(sheet(&session, at)?, *edge_id)?;
            Ok(edge_path(at, place))
        }
        _ => Err(invalid("comment on a shape or a connector in this diagram")),
    }
}

/// Copy a connector with what it joins.
fn take_line(page: &DiagramPage, place: usize) -> Reply<OldLine> {
    let edge = page.edges.get(place).ok_or_else(lost)?;
    check_open(page, edge.layer, edge.locked)?;
    let nodes = shapes(page);
    let end = |end: Option<(u64, Port)>| {
        let (id, port) = end?;
        let shape = nodes.iter().position(|node| node.id == id)?;
        Some(Joined {
            shape,
            shapes: nodes.len(),
            label: nodes[shape].label.clone(),
            port: ratio(port),
        })
    };
    Ok(OldLine {
        copy: page.clipboard_xml(&[], [edge.id]).map_err(|_| lost())?,
        layer: edge.layer,
        ends: [end(edge.from_node), end(edge.to_node)],
        style: page.style_text(Cell::Line(edge.id)),
        routed: edge.finds_its_way(),
    })
}

/// The shape that a connector was on. Shapes may have moved up or down in the meantime.
fn find_shape(page: &DiagramPage, was: &Joined) -> Option<u64> {
    let nodes = shapes(page);
    let here = nodes.get(was.shape);
    if let Some(node) = here.filter(|n| n.label == was.label || nodes.len() == was.shapes) {
        return Some(node.id);
    }
    let mut same = nodes.iter().filter(|node| node.label == was.label);
    let found = same.next()?;
    same.next().is_none().then_some(found.id)
}

/// Put a deleted connector on top of the others.
fn put_line(session: &mut DiagramSession, at: usize, line: &OldLine) -> Reply<()> {
    let source = open(line.copy.as_bytes()).map_err(|_| lost())?;
    let from = source.pages().first().ok_or_else(lost)?;
    let count = sheet(session, at)?.edges.len();
    done(session.paste_page(at, line.layer, from, 0.0, 0.0))?;
    let edges = &sheet(session, at)?.edges;
    let id = match edges.last() {
        Some(edge) if edges.len() == count + 1 => edge.id,
        _ => return Err(lost()),
    };
    for (start, end) in [true, false].into_iter().zip(&line.ends) {
        if let Some(end) = end {
            let shape = find_shape(sheet(session, at)?, end).ok_or_else(lost)?;
            let to = Terminal::Node(shape, port(end.port));
            done(session.set_terminal(at, id, start, to))?;
        }
    }
    if let Some(style) = &line.style {
        done(session.set_style_text(at, Cell::Line(id), style))?;
    }
    if line.routed {
        done(session.reset_route(at, id))?;
    }
    Ok(())
}

/// Bring a deleted connector back below the ones that were above it.
fn restore_line(
    session: &mut DiagramSession,
    at: usize,
    place: usize,
    line: &OldLine,
) -> Reply<()> {
    let above: Vec<u64> = sheet(session, at)?
        .edges
        .iter()
        .skip(place)
        .map(|edge| edge.id)
        .collect();
    put_line(session, at, line)?;
    for id in above {
        let page = sheet(session, at)?;
        let (now, _) = edge_at(page, id)?;
        let line = take_line(page, now)?;
        done(session.delete_edge(at, id))?;
        put_line(session, at, &line)?;
    }
    Ok(())
}

fn free_end(edge: &DiagramEdge, start: bool) -> Option<(f32, f32)> {
    match edge.terminal(start) {
        Some(Terminal::Point(x, y)) => Some((x, y)),
        _ => None,
    }
}

/// Bring a deleted shape back at its place, and connect what still ends where it was.
fn restore_shape(
    session: &mut DiagramSession,
    at: usize,
    place: usize,
    shape: &OldShape,
) -> Reply<()> {
    let source = open(shape.copy.as_bytes()).map_err(|_| lost())?;
    let from = source.pages().first().ok_or_else(lost)?;
    let ids = done(session.paste_nodes(at, shape.layer, &from.nodes, 0.0, 0.0))?;
    let [id] = ids[..] else {
        return Err(lost());
    };
    let above: Vec<u64> = shapes(sheet(session, at)?)
        .into_iter()
        .map(|node| node.id)
        .filter(|node| *node != id)
        .skip(place)
        .collect();
    if !above.is_empty() {
        done(session.order_nodes(at, &above, Order::Front))?;
    }
    for end in &shape.ends {
        let page = sheet(session, at)?;
        let fits = |edge: &&DiagramEdge| {
            free_end(edge, end.start)
                .is_some_and(|(x, y)| (x - end.at.0).abs() < 1.0 && (y - end.at.1).abs() < 1.0)
        };
        let line = page.edges.get(end.line).filter(fits);
        let Some(line) = line.or_else(|| page.edges.iter().find(fits)) else {
            // Someone has put this end elsewhere.
            continue;
        };
        let line = line.id;
        let to = Terminal::Node(id, port(end.port));
        done(session.set_terminal(at, line, end.start, to))?;
        let now = sheet(session, at)?.style_text(Cell::Line(line));
        let mut style = now.ok_or_else(lost)?;
        for (key, value) in end.style.split(';').filter_map(|part| part.split_once('=')) {
            if key.starts_with(if end.start { "exit" } else { "entry" }) {
                style = with(&style, key, value);
            }
        }
        done(session.set_style_text(at, Cell::Line(line), &style))?;
    }
    Ok(())
}

fn delete_node(session: &mut DiagramSession, at: usize, id: u64) -> Reply<UnitChange> {
    let page = sheet(session, at)?;
    let (place, node) = node_at(page, id)?;
    check_open(page, node.layer, node.locked)?;
    let layer = node.layer;
    let copy = page.clipboard_xml(&[id], []).ok();
    let counts = (page.nodes.len(), page.edges.len());
    let mut ends = Vec::new();
    let mut also = BTreeSet::new();
    for (line, edge) in page.edges.iter().enumerate() {
        for (start, end) in [(true, edge.from_node), (false, edge.to_node)] {
            if let Some((_, port)) = end.filter(|(node, _)| *node == id) {
                also.insert(edge_path(at, line));
                let style = page.style_text(Cell::Line(edge.id)).unwrap_or_default();
                let port = ratio(port);
                ends.push((line, start, port, style));
            }
        }
    }
    done(session.delete_node(at, id))?;

    let page = sheet(session, at)?;
    let mut change = UnitChange::new(node_path(at, place), ChangeEffect::Removed).moving(1);
    change.also = also.into_iter().collect();
    // What was in the shape, or drawn in it, went with it. That can't be put back.
    let alone = (page.nodes.len() + 1, page.edges.len()) == counts;
    let ends: Option<Vec<OldEnd>> = ends
        .into_iter()
        .map(|(line, start, port, style)| {
            let at = free_end(page.edges.get(line)?, start)?;
            Some(OldEnd {
                line,
                start,
                port,
                at,
                style,
            })
        })
        .collect();
    if let (true, Some(copy), Some(ends)) = (alone, copy, ends) {
        if copy.len() <= MAX_COPY {
            let shape = OldShape { copy, layer, ends };
            change = change.with_before(encode(&Before::Shape(shape))?);
        }
    }
    Ok(change)
}

/// A new label. When it can't hold the formatting inside the old one, there is no way back.
fn relabelled(
    session: &DiagramSession,
    target: TargetPath,
    id: u64,
    before: &Before,
) -> Reply<UnitChange> {
    let change = UnitChange::new(target, ChangeEffect::Changed);
    if session.plain_labels().contains(&id) {
        return Ok(change);
    }
    Ok(change.with_before(encode(before)?))
}

pub(super) fn change(bytes: &[u8], edit: &RosoomMutation) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let changes = match edit {
        RosoomMutation::AddPage { name } => {
            let last = session.pages().last().ok_or_else(unreadable)?;
            let (width, height) = (last.width, last.height);
            let at = done(session.add_page(page_name(name)?, width, height))?;
            vec![UnitChange::new(page_path(at), ChangeEffect::Created).moving(1)]
        }
        RosoomMutation::AddNode {
            page_index,
            kind,
            x,
            y,
            width,
            height,
            label,
        } => {
            let at = *page_index as usize;
            let area = bounds(*x, *y, *width, *height)?;
            let id = add_node(&mut session, at, kind, area, label)?;
            let (place, _) = node_at(sheet(&session, at)?, id)?;
            vec![UnitChange::new(node_path(at, place), ChangeEffect::Created).moving(1)]
        }
        RosoomMutation::UpdateNodeLabel {
            page_index,
            node_id,
            label,
        } => {
            let at = *page_index as usize;
            let page = sheet(&session, at)?;
            let (place, node) = node_at(page, *node_id)?;
            check_open(page, node.layer, node.locked)?;
            let label = clean(label)?;
            if node.label == label {
                Vec::new()
            } else {
                let before = Before::Label {
                    text: node.label.clone(),
                    rtl: node.rtl,
                };
                done(session.set_node_label(at, *node_id, label, None))?;
                let target = node_path(at, place);
                vec![relabelled(&session, target, *node_id, &before)?]
            }
        }
        RosoomMutation::MoveResizeNode {
            page_index,
            node_id,
            x,
            y,
            width,
            height,
        } => {
            let at = *page_index as usize;
            let page = sheet(&session, at)?;
            let (place, node) = node_at(page, *node_id)?;
            check_open(page, node.layer, node.locked)?;
            let (old, new) = (node.bounds, bounds(*x, *y, *width, *height)?);
            if old == new {
                Vec::new()
            } else {
                // What is in it moves along.
                let inside = page.below(vec![*node_id]);
                let inside = shapes(page)
                    .into_iter()
                    .enumerate()
                    .filter(|(_, node)| inside.contains(&node.id))
                    .map(|(place, _)| node_path(at, place))
                    .collect();
                done(session.resize_node(at, *node_id, new))?;
                let mut change = UnitChange::new(node_path(at, place), ChangeEffect::Changed);
                change.also = inside;
                vec![change.with_before(encode(&Before::Bounds(sides(old)))?)]
            }
        }
        RosoomMutation::DeleteNode {
            page_index,
            node_id,
        } => {
            vec![delete_node(&mut session, *page_index as usize, *node_id)?]
        }
        RosoomMutation::ConnectNodes {
            page_index,
            from_node,
            to_node,
            label,
            route: kind,
        } => {
            let at = *page_index as usize;
            let page = sheet(&session, at)?;
            node_at(page, *from_node)?;
            node_at(page, *to_node)?;
            let place = page.edges.len();
            let label = label.as_deref().unwrap_or_default();
            let kind = route(kind.as_deref())?;
            connect(&mut session, at, [*from_node, *to_node], label, kind)?;
            let page = sheet(&session, at)?;
            let edge = page.edges.get(place).ok_or_else(not_kept)?;
            let mut change = UnitChange::new(edge_path(at, place), ChangeEffect::Created).moving(1);
            change.also = joined(at, &places(page), edge);
            vec![change]
        }
        RosoomMutation::UpdateEdgeLabel {
            page_index,
            edge_id,
            label,
        } => {
            let at = *page_index as usize;
            let page = sheet(&session, at)?;
            let (place, edge) = edge_at(page, *edge_id)?;
            check_open(page, edge.layer, edge.locked)?;
            let label = clean(label)?;
            if edge.label == label {
                Vec::new()
            } else {
                let before = Before::Label {
                    text: edge.label.clone(),
                    rtl: edge.rtl,
                };
                done(session.set_edge_label(at, *edge_id, label, None))?;
                let target = edge_path(at, place);
                vec![relabelled(&session, target, *edge_id, &before)?]
            }
        }
        RosoomMutation::DeleteEdge {
            page_index,
            edge_id,
        } => {
            let at = *page_index as usize;
            let page = sheet(&session, at)?;
            let (place, edge) = edge_at(page, *edge_id)?;
            check_open(page, edge.layer, edge.locked)?;
            let mut change = UnitChange::new(edge_path(at, place), ChangeEffect::Removed).moving(1);
            change.also = joined(at, &places(page), edge);
            if let Ok(line) = take_line(page, place) {
                if line.copy.len() <= MAX_COPY {
                    change = change.with_before(encode(&Before::Line(line))?);
                }
            }
            done(session.delete_edge(at, *edge_id))?;
            vec![change]
        }
    };
    Ok(EngineEdit {
        bytes: save(&session)?,
        changes,
        before_style: None,
    })
}

/// A part of draw.io's `key=value;` style text.
fn part<'a>(style: &'a str, key: &str) -> Option<&'a str> {
    let mut parts = style.split(';').rev().filter_map(|p| p.split_once('='));
    parts.find(|(k, _)| *k == key).map(|(_, value)| value)
}

/// The same style with another value for this key.
fn with(style: &str, key: &str, value: &str) -> String {
    let mut text = String::with_capacity(style.len() + key.len() + value.len() + 2);
    for part in style.split(';').filter(|part| !part.is_empty()) {
        if part.split_once('=').map_or(part, |(k, _)| k) != key {
            text.push_str(part);
            text.push(';');
        }
    }
    let _ = write!(text, "{key}={value};");
    text
}

fn color(text: &str, may_be_none: bool) -> Reply<String> {
    if may_be_none && text == "none" {
        return Ok(text.to_owned());
    }
    let color = parse_hex_color(text).ok_or_else(|| invalid("colours are #RRGGBB"))?;
    Ok(hex_color(color))
}

fn number(value: f32, low: f32, high: f32) -> Reply<f32> {
    if (low..=high).contains(&value) {
        Ok(value)
    } else {
        Err(invalid("a size is out of range"))
    }
}

/// The style text with the fields of the patch.
fn new_style(patch: &RosoomStylePatch, old: &str) -> Reply<String> {
    let flag = |on: bool| String::from(if on { "1" } else { "0" });
    let mut fields: Vec<(&str, String)> = Vec::new();
    if let Some(text) = &patch.fill_color_hex {
        fields.push(("fillColor", color(text, true)?));
    }
    if let Some(text) = &patch.stroke_color_hex {
        fields.push(("strokeColor", color(text, true)?));
    }
    if let Some(width) = patch.stroke_width {
        fields.push(("strokeWidth", number(width, 0.0, 64.0)?.to_string()));
    }
    for (key, on) in [
        ("rounded", patch.rounded),
        ("dashed", patch.dashed),
        ("shadow", patch.shadow),
    ] {
        fields.extend(on.map(|on| (key, flag(on))));
    }
    if let Some(opacity) = patch.opacity {
        let share = (number(opacity, 0.0, 1.0)? * 100.0).round();
        fields.push(("opacity", share.to_string()));
    }
    if let Some(kind) = &patch.route_kind {
        let kind = route(Some(kind))?;
        let angled = kind == RouteKind::RightAngled;
        let style = if angled {
            "orthogonalEdgeStyle"
        } else {
            "none"
        };
        fields.push(("edgeStyle", style.to_owned()));
        fields.push(("curved", flag(kind == RouteKind::Curved)));
    }
    for (key, name) in [
        ("startArrow", &patch.start_arrow),
        ("endArrow", &patch.end_arrow),
    ] {
        if let Some(name) = name {
            if !ARROWS.contains(&name.as_str()) {
                return Err(invalid(
                    "an arrow is none, classic, block, open, oval or diamond",
                ));
            }
            fields.push((key, name.clone()));
        }
    }
    if let Some(size) = patch.font_size_pt {
        fields.push(("fontSize", number(size, 1.0, 256.0)?.to_string()));
    }
    if let Some(text) = &patch.text_color_hex {
        fields.push(("fontColor", color(text, false)?));
    }
    if patch.bold.is_some() || patch.italic.is_some() {
        let mut bits = letters(old);
        for (bit, on) in [(1, patch.bold), (2, patch.italic)] {
            match on {
                Some(true) => bits |= bit,
                Some(false) => bits &= !bit,
                None => {}
            }
        }
        fields.push(("fontStyle", bits.to_string()));
    }
    let mut style = old.to_owned();
    for (key, value) in fields {
        style = with(&style, key, &value);
    }
    Ok(style)
}

/// Bold and italic, as bits.
fn letters(style: &str) -> u8 {
    let bits = part(style, "fontStyle").and_then(|bits| bits.parse().ok());
    bits.unwrap_or(0)
}

/// The old values of the fields a patch changes.
fn old_style(patch: &RosoomStylePatch, old: &str, cell: Drawn<'_>) -> StylePatch {
    let hex = |[r, g, b, _]: [u8; 4]| hex_color([r, g, b]);
    let is_on = |key: &str| part(old, key) == Some("1");
    let (line, width, text, size) = match cell {
        Drawn::Shape(node) => (
            node.stroke,
            node.stroke_width,
            node.text_color,
            node.font_size,
        ),
        Drawn::Line(edge) => (
            edge.stroke.color,
            edge.stroke.width,
            edge.label_color.unwrap_or([0, 0, 0, 255]),
            edge.font_size.unwrap_or(11.0),
        ),
    };
    let mut was = RosoomStylePatch::new(patch.target.clone());
    if let Drawn::Shape(node) = cell {
        let fill = node.fill.map_or_else(|| "none".to_owned(), hex);
        was.fill_color_hex = patch.fill_color_hex.as_ref().map(|_| fill);
    }
    was.stroke_color_hex = patch.stroke_color_hex.as_ref().map(|_| {
        if part(old, "strokeColor") == Some("none") {
            "none".to_owned()
        } else {
            hex(line)
        }
    });
    was.stroke_width = patch.stroke_width.map(|_| width);
    was.rounded = patch.rounded.map(|_| is_on("rounded"));
    was.dashed = patch.dashed.map(|_| is_on("dashed"));
    was.shadow = patch.shadow.map(|_| is_on("shadow"));
    was.opacity = patch.opacity.map(|_| {
        let share = part(old, "opacity").and_then(|share| share.parse::<f32>().ok());
        share.map_or(1.0, |share| share / 100.0)
    });
    if let Drawn::Line(edge) = cell {
        let kind = match edge.route_kind() {
            RouteKind::Straight => "straight",
            RouteKind::RightAngled => "right_angled",
            RouteKind::Curved => "curved",
        };
        was.route_kind = patch.route_kind.as_ref().map(|_| kind.to_owned());
        let arrow = |key: &str, usual: &str| part(old, key).unwrap_or(usual).to_owned();
        let start = patch.start_arrow.as_ref();
        was.start_arrow = start.map(|_| arrow("startArrow", "none"));
        let end = patch.end_arrow.as_ref();
        was.end_arrow = end.map(|_| arrow("endArrow", "classic"));
    }
    was.font_size_pt = patch.font_size_pt.map(|_| size);
    was.text_color_hex = patch.text_color_hex.as_ref().map(|_| hex(text));
    was.bold = patch.bold.map(|_| letters(old) & 1 != 0);
    was.italic = patch.italic.map(|_| letters(old) & 2 != 0);
    StylePatch::Rosoom(was)
}

#[derive(Clone, Copy)]
enum Drawn<'a> {
    Shape(&'a DiagramNode),
    Line(&'a DiagramEdge),
}

pub(super) fn style(bytes: &[u8], patch: &RosoomStylePatch) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let (at, cell) = match &patch.target {
        RosoomStyleTarget::Node {
            page_index,
            node_id,
        } => (*page_index as usize, Cell::Shape(*node_id)),
        RosoomStyleTarget::Edge {
            page_index,
            edge_id,
        } => (*page_index as usize, Cell::Line(*edge_id)),
    };
    let page = sheet(&session, at)?;
    let (target, drawn) = match cell {
        Cell::Shape(id) => {
            let (place, node) = node_at(page, id)?;
            check_open(page, node.layer, node.locked)?;
            let arrows = patch.start_arrow.is_some() || patch.end_arrow.is_some();
            if arrows || patch.route_kind.is_some() || patch.dashed.is_some() {
                return Err(invalid(
                    "only a connector has a route, arrows and a dashed line",
                ));
            }
            (node_path(at, place), Drawn::Shape(node))
        }
        Cell::Line(id) => {
            let (place, edge) = edge_at(page, id)?;
            check_open(page, edge.layer, edge.locked)?;
            if patch.fill_color_hex.is_some() {
                return Err(invalid("a connector has no fill"));
            }
            (edge_path(at, place), Drawn::Line(edge))
        }
    };
    let old = page.style_text(cell).ok_or_else(|| {
        unsupported("the look of pictures, icons and groups can't be changed here")
    })?;
    let before_style = old_style(patch, &old, drawn);
    let new = new_style(patch, &old)?;
    let mut changes = Vec::new();
    if done(session.set_style_text(at, cell, &new))? {
        let change = UnitChange::new(target, ChangeEffect::Changed);
        changes.push(change.with_before(encode(&Before::Style(old))?));
    }
    Ok(EngineEdit {
        bytes: save(&session)?,
        changes,
        before_style: Some(before_style),
    })
}

pub(super) fn revert(bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    let mut session = open_to_edit(bytes)?;
    for step in steps {
        let at = step.target.index(Axis::Page).ok_or_else(lost)? as usize;
        let page = sheet(&session, at)?;
        let node = step.target.index(Axis::Node).map(|place| place as usize);
        let edge = step.target.index(Axis::Edge).map(|place| place as usize);
        let shape = node.and_then(|place| shapes(page).get(place).map(|node| node.id));
        let line = edge.and_then(|place| page.edges.get(place).map(|edge| edge.id));
        if step.effect == ChangeEffect::Created {
            match (node, edge) {
                (Some(_), _) => done(session.delete_node(at, shape.ok_or_else(lost)?))?,
                (_, Some(_)) => done(session.delete_edge(at, line.ok_or_else(lost)?))?,
                _ => done(session.delete_page(at))?,
            }
            continue;
        }
        match decode::<Before>(step)? {
            Before::Style(old) => {
                let cell = shape.map(Cell::Shape).or(line.map(Cell::Line));
                done(session.set_style_text(at, cell.ok_or_else(lost)?, &old))?;
            }
            Before::Label { text, rtl } => match (shape, line) {
                (Some(id), _) => done(session.set_node_label(at, id, text, rtl))?,
                (_, Some(id)) => done(session.set_edge_label(at, id, text, rtl))?,
                _ => return Err(lost()),
            },
            Before::Bounds([x, y, w, h]) => {
                let id = shape.ok_or_else(lost)?;
                done(session.resize_node(at, id, Box2 { x, y, w, h }))?;
            }
            Before::Shape(old) => {
                restore_shape(&mut session, at, node.ok_or_else(lost)?, &old)?;
            }
            Before::Line(old) => {
                restore_line(&mut session, at, edge.ok_or_else(lost)?, &old)?;
            }
        }
    }
    save(&session)
}

/// The parts of a style that are not compared elsewhere, without the usual values.
fn rest(style: &str) -> String {
    const APART: [&str; 14] = [
        "html",
        "whiteSpace",
        "spacing",
        "rounded",
        "arcSize",
        "absoluteArcSize",
        "fillColor",
        "strokeColor",
        "strokeWidth",
        "fontColor",
        "fontSize",
        "fontFamily",
        "fontStyle",
        "rotation",
    ];
    const USUAL: [&str; 6] = [
        "align=center",
        "verticalAlign=middle",
        "opacity=100",
        "shadow=0",
        "dashed=0",
        "",
    ];
    let parts: BTreeSet<&str> = style
        .split(';')
        .map(str::trim)
        .filter(|part| !USUAL.contains(part))
        .filter(|part| !APART.contains(&part.split_once('=').map_or(*part, |(key, _)| key)))
        .collect();
    parts.into_iter().collect::<Vec<_>>().join(";")
}

fn near(sides: [f32; 4]) -> [i64; 4] {
    sides.map(|side| (f64::from(side) * 10.0).round() as i64)
}

fn node_look(
    session: &DiagramSession,
    at: usize,
    page: &DiagramPage,
    node: &DiagramNode,
) -> String {
    let holder = node.group_id;
    let holder = holder.and_then(|id| page.nodes.iter().find(|node| node.id == id));
    let mut look = format!(
        "{:?}|{:?}|{:.1}|{}|{:?}|{:?}|{:?}|{:.2}|{:.1}|{}|{:?}|{}|{:?}|{:?}",
        node.kind,
        near(sides(node.bounds)),
        node.rotation_deg,
        node.label,
        node.html_label,
        node.fill,
        node.stroke,
        node.stroke_width,
        node.font_size,
        node.font_family,
        node.text_color,
        node.headline,
        node.radius,
        node.state,
    );
    let _ = write!(
        look,
        "|{}|{}|{:?}|{:?}|{:?}",
        node.layer,
        node.group,
        holder.map(|holder| holder.label.as_str()),
        node.rtl
            .filter(|rtl| Some(*rtl) != super::reads_rtl(&node.label)),
        session
            .cell_data(at, node.id)
            .filter(|data| !data.entries.is_empty()),
    );
    let bits = letters(&node.source_style);
    let _ = write!(look, "|{bits}|{}", rest(&node.source_style));
    look
}

fn edge_look(
    session: &DiagramSession,
    at: usize,
    page: &DiagramPage,
    edge: &DiagramEdge,
) -> String {
    let end = |end: Option<(u64, Port)>, free: Option<(f32, f32)>| match end {
        Some((id, port)) => {
            let node = page.nodes.iter().find(|node| node.id == id);
            let node = node.map(|node| (node.kind, node.label.as_str()));
            format!("{node:?}{:?}", ratio(port))
        }
        None => {
            let (x, y) = free.unwrap_or_default();
            format!("{:?}", near([x, y, 0.0, 0.0]))
        }
    };
    // The editor moves the bends it found itself when a shape moves.
    let bends = edge.waypoints.iter().filter(|_| !edge.finds_its_way());
    let bends: Vec<[i64; 4]> = bends.map(|(x, y)| near([*x, *y, 0.0, 0.0])).collect();
    let mut look = format!(
        "{}|{}|{bends:?}|{}|{:?}|{:?}|{:?}|{:?}",
        end(edge.from_node, edge.from_point),
        end(edge.to_node, edge.to_point),
        edge.label,
        edge.route_kind(),
        edge.stroke,
        edge.rounded,
        edge.label_color,
    );
    for label in &edge.labels {
        let _ = write!(look, "|{}|{:?}", label.text, label.place);
    }
    let _ = write!(
        look,
        "|{:?}|{}|{}|{}|{:?}|{:?}",
        edge.font_size,
        edge.font_family,
        edge.font_style,
        edge.layer,
        edge.state,
        session
            .cell_data(at, edge.id)
            .filter(|data| !data.entries.is_empty()),
    );
    look
}

pub(super) fn units(bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    let session = open(bytes)?;
    let mut units = Vec::new();
    for (at, page) in session.pages().iter().enumerate() {
        let mut inner = Vec::with_capacity(page.nodes.len() + page.edges.len());
        for (place, node) in shapes(page).into_iter().enumerate() {
            let look = node_look(&session, at, page, node);
            inner.push(unit(node_path(at, place), &look));
        }
        let places = places(page);
        for (place, edge) in page.edges.iter().enumerate() {
            let look = edge_look(&session, at, page, edge);
            let mut line = unit(edge_path(at, place), &look);
            line.also = joined(at, &places, edge);
            inner.push(line);
        }
        let mut whole = format!(
            "{}|{}|{}|{:?}|{:?}",
            page.name, page.width, page.height, page.background, page.layers
        );
        for part in &inner {
            let _ = write!(whole, "\u{1}{}", part.digest);
        }
        units.push(unit(page_path(at), &whole));
        units.append(&mut inner);
    }
    Ok(units)
}

#[path = "../../../open-formats/drawing.rs"]
mod drawing;

pub(super) fn package(bytes: &[u8], ext: &str) -> Reply<Vec<u8>> {
    let session = if matches!(ext, "odg" | "fodg") {
        let (session, missing) = done(DiagramSession::from_odg(bytes))?;
        if !missing.is_empty() {
            return Err(not_kept());
        }
        session
    } else {
        drawing::editable_svg(bytes, true)
            .ok_or_else(|| unsupported("this SVG cannot be edited without loss"))?
    };
    save(&session)
}

pub(super) fn converted(bytes: &[u8], ext: &str) -> Reply<Vec<u8>> {
    let session = open_to_edit(bytes)?;
    let output = if ext == "svg" {
        drawing::svg(&session)
    } else {
        drawing::odg(&session, ext == "fodg")
    }
    .ok_or_else(not_kept)?;
    if words(&session) != words(&open(&package(&output, ext)?)?) {
        return Err(not_kept());
    }
    Ok(output)
}
