//! How the shapes and connectors of a diagram look, and one change of that.
//!
//! The engine has a colour for each fill, outline, line and text, a width, and dashes for
//! connectors. Fonts, sizes, styles and sides of text cannot be changed with it.

use crate::rosoom::{from_node_kind, map_rosoom_err};
use maktab_protocol::web::look::{DiagramLook, LookChange, Rgb, NEW_LINE_WIDTH};
use maktab_protocol::web::scene::{DiagramNodeKind, SceneTarget};
use maktab_protocol::web::WebErrorCode;
use rosoom_core::edit::{DiagramEdge, DiagramNode, DiagramSession, Lettering, Retype};
use rosoom_core::{Color, TextBox};

const PLAIN: Color = [0, 0, 0, 255];

fn rgb([r, g, b, _]: Color) -> Rgb {
    [r, g, b]
}

/// `color` lets as much through as `old` did. One that could not be seen gets solid.
fn painted([r, g, b]: Rgb, old: Color) -> Color {
    [r, g, b, if old[3] == 0 { 255 } else { old[3] }]
}

/// `None` for a line that is not drawn.
fn drawn(color: Color, width: f32) -> Option<Rgb> {
    (color[3] > 0 && width > 0.0).then(|| rgb(color))
}

/// In hundredths. Only no width at all is 0.
fn hundredths(width: f32) -> u32 {
    if width > 0.0 {
        ((width * 100.0).round() as u32).max(1)
    } else {
        0
    }
}

fn unit(width: u32) -> f32 {
    width as f32 / 100.0
}

/// The colour that words in the label of `node` have of their own: of all words, and whether
/// they are not all the same.
fn inner_color(node: &DiagramNode) -> (Option<Color>, bool) {
    let Some(html) = node.html_label.as_deref().filter(|raw| raw.contains('<')) else {
        return (None, false);
    };
    let mut text = TextBox::default();
    rosoom_core::label::rich(&mut text, html);
    let mut colors = text.runs.iter().map(|run| run.color);
    let first = colors.next().flatten();
    if colors.all(|color| color == first) {
        (first, false)
    } else {
        (None, true)
    }
}

/// `open`: neither it, its layer nor what it is in is locked or hidden. `shown` is the
/// colour of text that has none of its own, where it is not black.
pub(crate) fn of_node(node: &DiagramNode, open: bool, shown: Option<Color>) -> DiagramLook {
    // The engine draws neither for a text box.
    let has_shape = from_node_kind(node.kind) != DiagramNodeKind::TextBox;
    let (inner, colors) = inner_color(node);
    let auto_color = node.plain_ink() && inner.is_none() && !colors;
    DiagramLook {
        color: rgb(inner
            .or(shown.filter(|_| auto_color))
            .unwrap_or(node.text_color)),
        auto_color,
        colors,
        fill: node.fill.filter(|fill| has_shape && fill[3] > 0).map(rgb),
        outline: drawn(node.stroke, node.stroke_width).filter(|_| has_shape),
        width: hundredths(node.stroke_width),
        dashed: false,
        locked: !open,
    }
}

pub(crate) fn of_edge(edge: &DiagramEdge, open: bool) -> DiagramLook {
    let line = &edge.stroke;
    DiagramLook {
        color: [0; 3],
        auto_color: false,
        colors: false,
        fill: None,
        outline: drawn(line.color, line.width),
        width: hundredths(line.width),
        dashed: !line.dash.is_empty(),
        locked: !open,
    }
}

/// `change` is for this look, and makes a difference to it.
fn is_new(
    look: DiagramLook,
    kind: Option<DiagramNodeKind>,
    change: &LookChange,
) -> Result<bool, WebErrorCode> {
    if !change.is_valid() {
        Err(WebErrorCode::Limit)
    } else if look.locked {
        Err(WebErrorCode::Permission)
    } else if !look.takes(kind, change) {
        Err(WebErrorCode::Unsupported)
    } else {
        Ok(look.with(change) != look)
    }
}

/// Give all of `target` the look of `change`, in one undo step. What has it already gets no
/// step, and nothing else of it changes.
pub(crate) fn format(
    session: &mut DiagramSession,
    target: SceneTarget,
    change: &LookChange,
) -> Result<(), WebErrorCode> {
    match target {
        SceneTarget::Node { page: at, node: id } => {
            let at = at as usize;
            let page = session.pages().get(at).ok_or(WebErrorCode::Conflict)?;
            let node = page.nodes.iter().find(|node| node.id == id);
            let node = node.ok_or(WebErrorCode::Conflict)?;
            let kind = Some(from_node_kind(node.kind));
            let mut open = vec![id];
            page.retain_open(&mut open);
            if !is_new(of_node(node, !open.is_empty(), None), kind, change)? {
                return Ok(());
            }
            let (ink, fill, line) = (node.text_color, node.fill, node.stroke);
            let no_width = node.stroke_width <= 0.0;
            let letters = |session: &mut DiagramSession, change| {
                session.retype(at, &[Lettering::Shape(id)], &[change])
            };
            match change {
                // Also of words that have another one in the label.
                LookChange::Color(color) => {
                    letters(session, Retype::Color(painted(*color, ink))).map(|_| ())
                }
                LookChange::AutoColor => letters(session, Retype::NoColor).map(|_| ()),
                LookChange::Fill(color) => {
                    let fill = color.map(|color| painted(color, fill.unwrap_or(PLAIN)));
                    session.set_node_style(at, id, Some(fill), None, None)
                }
                LookChange::Outline(Some(color)) => {
                    let width = no_width.then(|| unit(NEW_LINE_WIDTH));
                    session.set_node_style(at, id, None, Some(painted(*color, line)), width)
                }
                // draw.io draws a line of no width as a thin one, so the line is made clear.
                LookChange::Outline(None) => {
                    let [r, g, b, _] = line;
                    session.set_node_style(at, id, None, Some([r, g, b, 0]), None)
                }
                LookChange::LineWidth(width) => {
                    session.set_node_style(at, id, None, None, Some(unit(*width)))
                }
                _ => return Err(WebErrorCode::Unsupported),
            }
        }
        SceneTarget::Edge { page: at, edge: id } => {
            let at = at as usize;
            let page = session.pages().get(at).ok_or(WebErrorCode::Conflict)?;
            let edge = page.edges.iter().find(|edge| edge.id == id);
            let edge = edge.ok_or(WebErrorCode::Conflict)?;
            let open = page.open_lines().contains(&id);
            if !is_new(of_edge(edge, open), None, change)? {
                return Ok(());
            }
            let (color, width) = (edge.stroke.color, edge.stroke.width);
            let arrows = (edge.stroke.start_arrow, edge.stroke.end_arrow);
            match change {
                LookChange::Outline(Some(new)) => {
                    let width = if width > 0.0 {
                        width
                    } else {
                        unit(NEW_LINE_WIDTH)
                    };
                    session.set_edge_style(at, id, painted(*new, color), width, arrows)
                }
                LookChange::LineWidth(width) => {
                    session.set_edge_style(at, id, color, unit(*width), arrows)
                }
                // Only the other of the two gets here.
                LookChange::Dashed(_) => session.toggle_dash(at, id),
                _ => return Err(WebErrorCode::Unsupported),
            }
        }
        SceneTarget::Shape { .. } => return Err(WebErrorCode::Unsupported),
    }
    .map_err(|e| map_rosoom_err(&e))
}

/// What a person sees of a shape besides its place and words, for a fingerprint.
pub(crate) fn hash_node(buf: &mut Vec<u8>, node: &DiagramNode) {
    buf.push(u8::from(node.fill.is_some()));
    buf.extend_from_slice(&node.fill.unwrap_or_default());
    buf.extend_from_slice(&node.stroke);
    buf.extend_from_slice(&node.stroke_width.to_bits().to_le_bytes());
    buf.extend_from_slice(&node.text_color);
    buf.push(u8::from(node.plain_ink()));
}

pub(crate) fn hash_edge(buf: &mut Vec<u8>, edge: &DiagramEdge) {
    buf.extend_from_slice(&edge.stroke.color);
    buf.extend_from_slice(&edge.stroke.width.to_bits().to_le_bytes());
    buf.push(u8::from(!edge.stroke.dash.is_empty()));
}
