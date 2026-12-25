//! How a shape on a slide looks, and how to change that for all of it.

use maktab_protocol::web::look::{Look, LookChange, Rgb, MAX_FONT_NAME_BYTES, NEW_OUTLINE};
use maktab_protocol::web::scene::TextSide;
use maktab_protocol::web::WebErrorCode;
use shara2e7_core::edit::{
    DeckSession, ElementKind, SlideElement, TextAlign, TextFont, TextParagraph, TextRun,
};
use std::sync::Arc;

/// Hundredths of a point in one slide pixel.
const HUNDREDTHS: f32 = 75.0;
/// The width of a new outline, in slide pixels, as of a new shape.
const NEW_WIDTH: f32 = 1.5;

type Fill = Option<[u8; 4]>;
type Outline = Option<([u8; 4], f32)>;

/// The value all of `values` have.
fn common<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

fn rgb([r, g, b, _]: [u8; 4]) -> Rgb {
    [r, g, b]
}

/// `color`, as much seen through as `old` was. One that was not seen at all is now.
fn painted([r, g, b]: Rgb, old: Option<[u8; 4]>) -> [u8; 4] {
    let alpha = old.map(|[.., a]| a).filter(|a| *a > 0).unwrap_or(255);
    [r, g, b, alpha]
}

fn side_of(align: TextAlign) -> TextSide {
    match align {
        TextAlign::Left => TextSide::Left,
        TextAlign::Center => TextSide::Center,
        TextAlign::Right => TextSide::Right,
        TextAlign::Justify => TextSide::Justify,
    }
}

fn align_of(side: TextSide) -> TextAlign {
    match side {
        TextSide::Left => TextAlign::Left,
        TextSide::Center => TextAlign::Center,
        TextSide::Right => TextAlign::Right,
        TextSide::Justify => TextAlign::Justify,
    }
}

/// How `el` looks. `None` for what has no look of its own to change: a picture, a table, a
/// chart.
pub(crate) fn look_of(el: &SlideElement, new_text_pt: f32) -> Option<Look> {
    let ElementKind::Shape {
        fill,
        stroke,
        paragraphs,
        ..
    } = &el.kind
    else {
        return None;
    };
    let new = TextRun::plain("", new_text_pt);
    let all = || paragraphs.iter().flat_map(|p| &p.runs);
    // Letters count. A shape without any shows what its first letter will have.
    let mut runs: Vec<&TextRun> = all().filter(|run| !run.text.is_empty()).collect();
    if runs.is_empty() {
        runs = all().collect();
    }
    if runs.is_empty() {
        runs.push(&new);
    }
    let font = |of: fn(&TextFont) -> &Option<Arc<str>>| {
        common(
            runs.iter()
                .map(|run| of(&run.font).as_deref().unwrap_or("")),
        )
        .filter(|name| name.len() <= MAX_FONT_NAME_BYTES)
        .map(str::to_owned)
    };
    let sizes = || runs.iter().map(|run| (run.font_size * 10.0).round() as u32);
    let size = sizes().min().unwrap_or(0);
    Some(Look {
        font: font(|font| &font.latin),
        arabic_font: font(|font| &font.arabic),
        size,
        sizes: sizes().any(|other| other != size),
        bold: common(runs.iter().map(|run| run.bold)),
        italic: common(runs.iter().map(|run| run.italic)),
        underline: common(runs.iter().map(|run| run.underline)),
        color: common(runs.iter().map(|run| rgb(run.color))),
        side: common(paragraphs.iter().map(|p| side_of(p.align))),
        fill: fill.map(rgb),
        outline: stroke.map(|(color, _)| rgb(color)),
        outline_width: stroke.map_or(0, |(_, width)| (width * HUNDREDTHS).round() as u32),
    })
}

/// The fill and the outline after `change`, or `None` for a change of the text.
fn paint(change: &LookChange, fill: Fill, outline: Outline) -> Option<(Fill, Outline)> {
    let old = outline.map(|(color, _)| color);
    match change {
        LookChange::Fill(color) => Some((color.map(|color| painted(color, fill)), outline)),
        LookChange::Outline(color) => {
            let width = outline.map_or(NEW_WIDTH, |(_, width)| width);
            Some((fill, color.map(|color| (painted(color, old), width))))
        }
        LookChange::OutlineWidth(width) => {
            let color = old.unwrap_or_else(|| painted(NEW_OUTLINE, None));
            Some((fill, Some((color, *width as f32 / HUNDREDTHS))))
        }
        _ => None,
    }
}

fn restyle(paragraphs: &mut [TextParagraph], change: &LookChange) {
    for p in paragraphs {
        if let LookChange::Side(side) = change {
            p.align = align_of(*side);
        }
        for run in &mut p.runs {
            match change {
                LookChange::Font(name) => run.font.latin = Some(name.as_str().into()),
                LookChange::ArabicFont(name) => run.font.arabic = Some(name.as_str().into()),
                LookChange::Size(size) => run.font_size = *size as f32 / 10.0,
                LookChange::Bold(on) => run.bold = *on,
                LookChange::Italic(on) => run.italic = *on,
                LookChange::Underline(on) => run.underline = *on,
                LookChange::Color(color) => run.color = painted(*color, Some(run.color)),
                _ => {}
            }
        }
    }
}

/// Give all of shape `id` on slide `idx` the look of `change`, in one undo step. One that
/// has it already gets no step.
pub(crate) fn format_shape(
    session: &mut DeckSession,
    idx: usize,
    id: u64,
    change: &LookChange,
    new_text_pt: f32,
    fault: impl Fn(&dyn core::fmt::Display) -> WebErrorCode,
) -> Result<(), WebErrorCode> {
    if !change.is_valid() {
        return Err(WebErrorCode::Limit);
    }
    let el = session
        .slide(idx)
        .and_then(|slide| slide.element(id))
        .ok_or(WebErrorCode::Conflict)?;
    let ElementKind::Shape {
        fill,
        stroke,
        paragraphs,
        ..
    } = &el.kind
    else {
        return Err(WebErrorCode::Unsupported);
    };
    if let Some((fill, outline)) = paint(change, *fill, *stroke) {
        return session
            .set_shape_paint(idx, id, fill, outline)
            .map_err(|e| fault(&e));
    }
    let mut next = paragraphs.clone();
    if next.is_empty() {
        next.push(TextParagraph::plain("", new_text_pt, false));
    }
    for p in &mut next {
        // The first letter of an empty line gets the look too.
        if p.runs.is_empty() {
            p.runs.push(TextRun::plain("", new_text_pt));
        }
    }
    restyle(&mut next, change);
    if next == *paragraphs {
        return Ok(());
    }
    session
        .set_shape_paragraphs(idx, id, next)
        .map_err(|e| fault(&e))
}

/// What a person sees of the text, the fill and the outline of a shape, for a fingerprint.
pub(crate) fn hash_look(buf: &mut Vec<u8>, el: &SlideElement) {
    let ElementKind::Shape {
        fill,
        stroke,
        paragraphs,
        ..
    } = &el.kind
    else {
        return;
    };
    let color = |buf: &mut Vec<u8>, color: Fill| {
        buf.push(u8::from(color.is_some()));
        buf.extend_from_slice(&color.unwrap_or_default());
    };
    color(buf, *fill);
    color(buf, stroke.map(|(color, _)| color));
    let width = stroke.map_or(0.0, |(_, width)| width);
    buf.extend_from_slice(&width.to_bits().to_le_bytes());
    for p in paragraphs {
        buf.push(side_of(p.align) as u8);
        buf.extend_from_slice(&(p.runs.len() as u32).to_le_bytes());
        for run in &p.runs {
            buf.extend_from_slice(&(run.text.len() as u32).to_le_bytes());
            buf.push(u8::from(run.bold) | u8::from(run.italic) << 1 | u8::from(run.underline) << 2);
            buf.extend_from_slice(&run.font_size.to_bits().to_le_bytes());
            buf.extend_from_slice(&run.color);
            for name in [&run.font.latin, &run.font.arabic] {
                let name = name.as_deref();
                buf.push(u8::from(name.is_some()));
                let name = name.unwrap_or("");
                buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
                buf.extend_from_slice(name.as_bytes());
            }
        }
    }
}
