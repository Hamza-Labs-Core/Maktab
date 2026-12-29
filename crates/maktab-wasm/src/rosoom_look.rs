//! How the shapes and connectors of a diagram look, and one change of that.
//!
//! The engine has a colour for each fill, outline, line and text, a width, and dashes for
//! connectors. Letters have one font, size and style for a whole label, and words inside it
//! can have others: a change takes those away. A label with a place of its own, such as one
//! on a connector, has no side.

use crate::rosoom::{from_node_kind, hash_text, map_rosoom_err};
use maktab_protocol::web::look::{
    dark_for_text, DiagramLook, FontName, Letters, LookChange, Rgb, NEW_LINE_WIDTH,
};
use maktab_protocol::web::scene::{DiagramNodeKind, SceneTarget, TextSide};
use maktab_protocol::web::WebErrorCode;
use rosoom_core::edit::{
    DiagramEdge, DiagramNode, DiagramPage, DiagramSession, Lettering, Retype, Typeface,
};
use rosoom_core::label::Run;
use rosoom_core::{Align, Color, TextBox};
use std::collections::{BTreeMap, HashSet};

const PLAIN: Color = [0, 0, 0, 255];
/// What the engine calls the font of its new connectors.
const NEW_FONT: &str = "Alexandria";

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

fn tenths(size: f32) -> u32 {
    (size * 10.0).round().max(0.0) as u32
}

/// The words of a label with a formatting of their own. The rest of it is told as well, but
/// not the spaces and lines between them.
fn words_of(html: Option<&str>) -> Vec<Run> {
    let Some(html) = html.filter(|raw| raw.contains('<')) else {
        return Vec::new();
    };
    let mut text = TextBox::default();
    rosoom_core::label::rich(&mut text, html);
    let is_seen = |run: &Run| {
        let words = text.text.get(run.range.clone());
        words.is_some_and(|words| !words.trim().is_empty())
    };
    text.runs
        .iter()
        .filter(|run| is_seen(run))
        .cloned()
        .collect()
}

/// The colour the file gives to all `words` in the label of `node`, by themselves or for the
/// whole label, and whether they are not all the same. `None`: it gives none, or several.
fn text_color(node: &DiagramNode, words: &[Run]) -> (Option<Rgb>, bool) {
    let own = (!node.plain_ink()).then(|| rgb(node.text_color));
    let mut colors = words.iter().map(|run| run.color.map(rgb).or(own));
    let first = colors.next().unwrap_or(own);
    if colors.all(|color| color == first) {
        (first, false)
    } else {
        (None, true)
    }
}

/// `face` is how the engine sees the whole label, `font` what the file calls the font, and
/// `words` those that can look different.
fn letters(face: &Typeface, font: &str, words: &[Run]) -> Letters {
    let all = |on: bool, own: fn(&Run) -> bool| {
        let mut each = words.iter().map(|run| on || own(run));
        match each.next() {
            None => Some(on),
            Some(first) => each.all(|other| other == first).then_some(first),
        }
    };
    let mut fonts = words.iter().map(|run| run.font.as_deref().unwrap_or(font));
    let font = match fonts.next() {
        None => Some(font),
        Some(first) => fonts.all(|other| other == first).then_some(first),
    };
    let sizes = || {
        words
            .iter()
            .map(|run| tenths(run.size.unwrap_or(face.size)))
    };
    let size = sizes().min().unwrap_or_else(|| tenths(face.size));
    Letters {
        font: font.map(FontName::new),
        size,
        sizes: sizes().any(|other| other != size),
        bold: all(face.bold, |run| run.bold),
        italic: all(face.italic, |run| run.italic),
        underline: all(face.underline, |run| run.underline),
        side: face.align.map(|(side, _)| match side {
            Align::Left => TextSide::Left,
            Align::Center => TextSide::Center,
            Align::Right => TextSide::Right,
        }),
    }
}

/// The labels of a connector: its own one, and those that are cells of their own.
fn labels_of(edge: &DiagramEdge) -> impl Iterator<Item = Lettering> + '_ {
    let others = edge.labels.iter().map(|label| Some(label.id));
    std::iter::once(None)
        .chain(others)
        .map(|label| Lettering::Line(edge.id, label))
}

/// As in Rosoom, a translucent page background is painted over white paper.
pub(crate) fn dark_paper(page: &DiagramPage) -> bool {
    let Some([r, g, b, alpha]) = page.background_color() else {
        return false;
    };
    let a = u32::from(alpha);
    dark_for_text([r, g, b].map(|c| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8))
}

/// `open`: neither it, its layer nor what it is in is locked or hidden. `shown` is the
/// colour of text that has none of its own, where it is not black.
pub(crate) fn of_node(
    page: &DiagramPage,
    node: &DiagramNode,
    open: bool,
    shown: Option<Color>,
    dark_paper: bool,
) -> DiagramLook {
    // The engine draws neither for a text box.
    let has_shape = from_node_kind(node.kind) != DiagramNodeKind::TextBox;
    let words = words_of(node.html_label.as_deref());
    let (color, colors) = text_color(node, &words);
    let auto_color = color.is_none() && !colors;
    DiagramLook {
        color: color.unwrap_or_else(|| {
            let shown = shown.filter(|_| auto_color);
            rgb(shown.unwrap_or(node.text_color))
        }),
        auto_color,
        dark_paper,
        colors,
        fill: node.fill.filter(|fill| has_shape && fill[3] > 0).map(rgb),
        outline: drawn(node.stroke, node.stroke_width).filter(|_| has_shape),
        width: hundredths(node.stroke_width),
        dashed: false,
        locked: !open,
        letters: page
            .typeface(Lettering::Shape(node.id))
            .map(|face| letters(&face, &node.font_family, &words)),
    }
}

pub(crate) fn of_edge(page: &DiagramPage, edge: &DiagramEdge, open: bool) -> DiagramLook {
    let line = &edge.stroke;
    // What is seen. A connector without words shows how its next ones will look.
    let own = !edge.label.trim().is_empty() || edge.labels.is_empty();
    // Which words inside such a label look different, the engine does not tell.
    let seen = labels_of(edge).skip(usize::from(!own));
    let faces = seen.filter_map(|label| page.typeface(label));
    DiagramLook {
        color: [0; 3],
        auto_color: false,
        dark_paper: false,
        colors: false,
        fill: None,
        outline: drawn(line.color, line.width),
        width: hundredths(line.width),
        dashed: !line.dash.is_empty(),
        locked: !open,
        letters: faces
            .map(|face| {
                // One the engine takes for its own new lines, and the file does not name.
                let unnamed = edge.font_family.is_empty() && face.font == NEW_FONT;
                letters(&face, if unnamed { "" } else { &face.font }, &[])
            })
            .reduce(Letters::and),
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

/// What of `change` is not the same for each label: `look` is how one looks after it, and
/// `ink` the colour the engine has for it now.
fn share_of(change: &LookChange, look: &DiagramLook, ink: Color) -> u32 {
    match change {
        LookChange::SizeStep(_) => look.letters.map_or(0, |letters| letters.size),
        LookChange::Color(color) => u32::from(painted(*color, ink)[3]),
        _ => 0,
    }
}

/// What the engine calls `change` of letters, for those with the same [`share_of`] it.
fn retype_of(change: &LookChange, share: u32) -> Option<Retype> {
    Some(match change {
        // Also of words that have another one in the label.
        LookChange::Color([r, g, b]) => Retype::Color([*r, *g, *b, share as u8]),
        LookChange::AutoColor => Retype::NoColor,
        LookChange::Font(name) => Retype::Font(name.clone()),
        LookChange::Size(size) => Retype::Size(*size as f32 / 10.0),
        LookChange::SizeStep(_) => Retype::Size(share as f32 / 10.0),
        LookChange::Bold(on) => Retype::Bold(*on),
        LookChange::Italic(on) => Retype::Italic(*on),
        LookChange::Underline(on) => Retype::Underline(*on),
        LookChange::Side(side) => Retype::Align(match side {
            TextSide::Left => Align::Left,
            TextSide::Center => Align::Center,
            TextSide::Right => Align::Right,
            TextSide::Justify => return None,
        }),
        _ => return None,
    })
}

/// Give all of `targets`, on one page, the look of `change`, in one undo step. What has it
/// already gets no step, and nothing else changes. Either all of them get it or none.
pub(crate) fn format(
    session: &mut DiagramSession,
    targets: &[SceneTarget],
    change: &LookChange,
) -> Result<(), WebErrorCode> {
    let page_of = |target: &SceneTarget| match *target {
        SceneTarget::Node { page, .. } | SceneTarget::Edge { page, .. } => Ok(page as usize),
        SceneTarget::Shape { .. } => Err(WebErrorCode::Unsupported),
    };
    let at = page_of(targets.first().ok_or(WebErrorCode::Unsupported)?)?;
    let page = session.pages().get(at).ok_or(WebErrorCode::Conflict)?;
    // What the engine changes, found once for all of them.
    let (mut open, mut lines) = (Vec::new(), None::<HashSet<u64>>);
    for target in targets {
        match target {
            SceneTarget::Node { node, .. } => open.push(*node),
            _ => {
                lines.get_or_insert_with(|| page.open_lines().into_iter().collect());
            }
        }
    }
    page.retain_open(&mut open);
    let open: HashSet<u64> = open.into_iter().collect();
    let dark_paper = dark_paper(page);
    let mut seen = HashSet::new();
    let mut fresh = Vec::new();
    // Labels that get the very same after each other.
    let mut labels = BTreeMap::<u32, Vec<Lettering>>::new();
    for target in targets {
        if page_of(target)? != at {
            return Err(WebErrorCode::Conflict);
        }
        if !seen.insert(*target) {
            continue;
        }
        let id = target.semantic_id();
        let (kind, look, ink, own) = if let SceneTarget::Node { .. } = target {
            let node = page.nodes.iter().find(|node| node.id == id);
            let node = node.ok_or(WebErrorCode::Conflict)?;
            let look = of_node(page, node, open.contains(&id), None, dark_paper);
            let own = vec![Lettering::Shape(id)];
            (Some(from_node_kind(node.kind)), look, node.text_color, own)
        } else {
            let edge = page.edges.iter().find(|edge| edge.id == id);
            let edge = edge.ok_or(WebErrorCode::Conflict)?;
            let look = of_edge(
                page,
                edge,
                lines.as_ref().is_some_and(|all| all.contains(&id)),
            );
            (None, look, PLAIN, labels_of(edge).collect())
        };
        if is_new(look, kind, change)? {
            fresh.push(*target);
            let share = share_of(change, &look.with(change), ink);
            labels.entry(share).or_default().extend(own);
        }
    }
    if retype_of(change, 0).is_some() {
        in_one_step(
            session,
            labels.into_iter().collect(),
            |session, (share, labels)| {
                let retype = retype_of(change, share).ok_or(WebErrorCode::Unsupported)?;
                let made = session.retype(at, &labels, &[retype]);
                made.map_err(|e| map_rosoom_err(&e))
            },
        )
    } else {
        in_one_step(session, fresh, |session, target| {
            format_one(session, target, change).map(|()| true)
        })
    }
}

/// Make the edit for each of `parts`, all of them in one undo step. `edit` tells whether it
/// changed something. When one of them fails, `session` is as it was, with its Undo and Redo.
fn in_one_step<T>(
    session: &mut DiagramSession,
    parts: Vec<T>,
    mut edit: impl FnMut(&mut DiagramSession, T) -> Result<bool, WebErrorCode>,
) -> Result<(), WebErrorCode> {
    if parts.len() < 2 {
        for part in parts {
            edit(session, part)?;
        }
        return Ok(());
    }
    let mut draft = session.clone();
    let mut made = false;
    for part in parts {
        if edit(&mut draft, part)? {
            if made {
                draft.join_undo();
            }
            made = true;
        }
    }
    *session = draft;
    Ok(())
}

/// Another colour, width or dashes for `target`, which can have it and has not.
fn format_one(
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
            let (fill, line) = (node.fill, node.stroke);
            let no_width = node.stroke_width <= 0.0;
            match change {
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
    buf.extend_from_slice(&node.font_size.to_bits().to_le_bytes());
    buf.push(u8::from(node.headline));
    // The rest of its letters is in its style, or in that of its icon.
    hash_text(buf, &node.font_family);
    hash_text(buf, node.cloud_style.as_deref().unwrap_or_default());
}

pub(crate) fn hash_edge(buf: &mut Vec<u8>, edge: &DiagramEdge) {
    buf.extend_from_slice(&edge.stroke.color);
    buf.extend_from_slice(&edge.stroke.width.to_bits().to_le_bytes());
    buf.push(u8::from(!edge.stroke.dash.is_empty()));
    buf.extend_from_slice(&edge.font_size.unwrap_or(0.0).to_bits().to_le_bytes());
    buf.push(edge.font_style);
    hash_text(buf, &edge.font_family);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosoom_core::edit::NodeKind;

    #[test]
    fn an_edit_that_fails_midway_leaves_undo_and_redo_as_they_were() {
        let mut session = DiagramSession::new_blank(400.0, 300.0).expect("a page");
        let place = rosoom_core::Box2 {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 40.0,
        };
        let id = session
            .add_node(0, NodeKind::Rectangle, place, "A")
            .expect("a shape");
        let ink = |session: &DiagramSession| session.pages()[0].nodes[0].text_color;
        let start = ink(&session);
        session
            .set_node_ink(0, id, [9, 9, 9, 255])
            .expect("a colour");
        assert!(session.undo());
        let paint = |session: &mut DiagramSession, color: Option<Color>| {
            let color = color.ok_or(WebErrorCode::Conflict)?;
            let made = session.set_node_ink(0, id, color);
            made.map(|()| true).map_err(|e| map_rosoom_err(&e))
        };
        let (one, two) = ([1, 1, 1, 255], [2, 2, 2, 255]);
        let failed = in_one_step(&mut session, vec![Some(one), None], paint);
        assert_eq!(failed, Err(WebErrorCode::Conflict));
        assert_eq!(ink(&session), start);
        // What Redo brings is still the edit from before.
        assert!(session.redo());
        assert_eq!(ink(&session), [9, 9, 9, 255]);
        assert!(!session.can_redo());

        assert_eq!(
            in_one_step(&mut session, vec![Some(one), Some(two)], paint),
            Ok(())
        );
        assert_eq!(ink(&session), two);
        assert!(session.undo());
        assert_eq!(ink(&session), [9, 9, 9, 255]);
    }
}
