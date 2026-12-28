//! How a shape or a connector on a slide looks, and how to change that for all of it.

use super::map_shara2e7_err as fault;
use maktab_protocol::web::look::{stepped, FillKind, Look, LookChange, Rgb, MAX_FONT_NAME_BYTES};
use maktab_protocol::web::scene::TextSide;
use maktab_protocol::web::WebErrorCode;
use shara2e7_core::edit::{
    DeckSession, ElementKind, ShapeKind, SlideElement, TextAlign, TextFont, TextParagraph, TextRun,
};
use shara2e7_core::{is_line_end, Fill as Drawn, Item, Page};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Hundredths of a point in one slide pixel.
const HUNDREDTHS: f32 = 75.0;
/// The width of a new outline, in slide pixels, as of a new shape.
const NEW_WIDTH: f32 = 1.5;

type Fill = Option<[u8; 4]>;
type Outline = Option<([u8; 4], f32)>;

/// What the fill of each shape is besides a colour. The engine tells no more than a colour,
/// or none for a picture, and draws the fill of the file as long as that value stays. So
/// this holds for a shape together with the value.
#[derive(Default)]
pub(crate) struct Fills {
    known: HashMap<(u64, Fill), Option<FillKind>>,
    /// These have to be drawn alone to be told, and wait for that. Until then they are
    /// [`FillKind::Other`].
    unsure: HashSet<(u64, Fill)>,
}

/// So many shapes are drawn alone for one request. Each can take as long as its photo needs
/// to be read, and the page gives up a worker that does not answer in a few seconds.
const MAX_ALONE: usize = 4;

/// What one drawing of a slide tells about the fill of a shape.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    Nothing,
    Fill(Option<FillKind>),
    Unsure,
}

/// More than a deck can show. A new start only takes time.
const MAX_FILLS: usize = 16_384;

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

/// The web protocol represents distributed alignment as justified.
pub(super) fn side_of(align: TextAlign) -> TextSide {
    match align {
        TextAlign::Left => TextSide::Left,
        TextAlign::Center => TextSide::Center,
        TextAlign::Right => TextSide::Right,
        TextAlign::Justify | TextAlign::Distribute => TextSide::Justify,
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
pub(crate) fn look_of(el: &SlideElement, new_text_pt: f32, fills: &Fills) -> Option<Look> {
    let stroke = el.kind.outline()?;
    let ElementKind::Shape {
        fill, paragraphs, ..
    } = &el.kind
    else {
        return Some(Look::of_connector(
            stroke.map(|(color, width)| (rgb(color), hundredths(width))),
        ));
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
    let sizes = || runs.iter().map(|run| tenths(run.font_size));
    let fill_kind = fills.known.get(&(el.id, *fill)).copied().flatten();
    // A gradient has no one colour, and one that is not seen at all is none.
    let plain = fill.filter(|[.., a]| *a > 0 && fill_kind.is_none());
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
        fill: plain.map(rgb),
        fill_kind,
        outline: stroke.map(|(color, _)| rgb(color)),
        outline_width: stroke.map_or(0, |(_, width)| hundredths(width)),
        connector: false,
    })
}

/// The width of an outline in hundredths of a point.
fn hundredths(pixels: f32) -> u32 {
    (pixels * HUNDREDTHS).round() as u32
}

fn tenths(points: f32) -> u32 {
    (points * 10.0).round() as u32
}

/// `outline` in another colour, or none.
fn outlined(color: Option<Rgb>, outline: Outline) -> Outline {
    let width = outline.map_or(NEW_WIDTH, |(_, width)| width);
    color.map(|color| (painted(color, outline.map(|(old, _)| old)), width))
}

/// A fill the engine writes as the plain colour `color`, or as none. As long as the fill has
/// the value the engine read, it keeps the picture or the gradient of the file. That is the
/// first colour of a gradient and nothing for a picture, and a person can choose both. Then
/// this takes the next shade of blue, or a colour that is not seen at all.
fn plain_fill(
    session: &DeckSession,
    idx: usize,
    el: &SlideElement,
    color: Option<Rgb>,
    now: Fill,
) -> Result<Fill, WebErrorCode> {
    let next = color.map(|color| painted(color, now));
    if fill_kind(session, idx, el, next)?.is_none() {
        return Ok(next);
    }
    Ok(Some(match next {
        Some([r, g, b, a]) => [r, g, b ^ 1, a],
        None => [255, 255, 255, 0],
    }))
}

/// Call `see` for everything `items` draws, also in groups.
fn each_drawn<'a>(items: &'a [Item], see: &mut dyn FnMut(&'a Item)) {
    for item in items {
        match item {
            Item::Group { items, .. } => each_drawn(items, see),
            item => see(item),
        }
    }
}

/// What a drawn thing says about the fill of its shape.
fn drawn_kind(item: &Item, fill: Fill) -> Option<FillKind> {
    match item {
        // A picture that cannot be read is drawn as its name.
        Item::Placeholder { .. } => Some(FillKind::Picture),
        Item::Shape(shape) => match shape.fill.as_ref()? {
            // A pattern is drawn as a tile but keeps its foreground colour in
            // the editor. A picture has no such colour, even when tiled.
            Drawn::Image { repeat: true, .. } if fill.is_some() => Some(FillKind::Other),
            Drawn::Image { .. } => Some(FillKind::Picture),
            Drawn::Linear { .. } | Drawn::Radial { .. } => Some(FillKind::Gradient),
            Drawn::Hatch { .. } => Some(FillKind::Other),
            Drawn::Solid(_) => None,
        },
        _ => None,
    }
}

/// The arrowhead of an outline is filled too, but it is no fill of the shape.
fn is_solid(item: &Item) -> bool {
    matches!(
        item,
        Item::Shape(shape) if matches!(shape.fill, Some(Drawn::Solid(_))) && !is_line_end(shape)
    )
}

/// The page of a deck with one slide, as it is drawn.
fn page_of(deck: &DeckSession) -> Result<Page, WebErrorCode> {
    let deck = deck.to_deck().map_err(|e| fault(&e))?;
    let slide = deck.slide(0).ok_or(WebErrorCode::Conflict)?;
    Ok(slide.page.clone())
}

/// The engine draws nothing where the file has a fill it does not know.
fn is_left_out(shape: &ShapeKind, fill: Fill) -> bool {
    fill.is_some_and(|[.., a]| a > 0) && !shape.ready().is_some_and(|ready| ready.is_line())
}

/// What the fill of `el` is besides a colour once its value is `fill`: the shape is drawn
/// alone, and compared with what is drawn without it.
fn fill_kind(
    session: &DeckSession,
    idx: usize,
    el: &SlideElement,
    fill: Fill,
) -> Result<Option<FillKind>, WebErrorCode> {
    let ElementKind::Shape { shape, .. } = &el.kind else {
        return Ok(None);
    };
    let mut alone = session.only(idx, el.id).map_err(|e| fault(&e))?;
    alone
        .set_shape_paragraphs(0, el.id, Vec::new())
        .and_then(|()| alone.set_shape_paint(0, el.id, fill, Some((MARK, 1.0))))
        .map_err(|e| fault(&e))?;
    let with = page_of(&alone)?;
    alone.delete_elements(0, &[el.id]).map_err(|e| fault(&e))?;
    let mut behind = 0;
    each_drawn(&page_of(&alone)?.items, &mut |_| behind += 1);
    let (mut kind, mut solid, mut seen) = (None, false, 0);
    each_drawn(&with.items, &mut |item| {
        seen += 1;
        if seen > behind {
            kind = kind.or(drawn_kind(item, fill));
            solid |= is_solid(item);
        }
    });
    let left_out = seen > behind && !solid && is_left_out(shape, fill);
    Ok(kind.or(left_out.then_some(FillKind::Other)))
}

/// The outline a shape gets while its fill is looked up. The rest is its number.
const MARK: [u8; 4] = [0, 0, 0, 255];

impl Fills {
    /// Look up the fills of the first `count` objects of slide `idx` that are not known yet.
    /// One drawing of the slide settles most of them: every shape gets an outline in a
    /// colour of its own there, which tells it apart. A shape that is still not clear is
    /// drawn alone, a few for each request: the next ones go on with the rest.
    pub fn look_up(
        &mut self,
        session: &DeckSession,
        idx: usize,
        count: usize,
    ) -> Result<(), WebErrorCode> {
        let elements = session
            .slide(idx)
            .map_or(&[][..], |slide| slide.elements.as_slice());
        let new: Vec<(&SlideElement, &ShapeKind, Fill)> = elements
            .iter()
            .take(count)
            .filter_map(|el| match &el.kind {
                ElementKind::Shape { shape, fill, .. } => Some((el, shape, *fill)),
                _ => None,
            })
            .filter(|(el, _, fill)| !self.known.contains_key(&(el.id, *fill)))
            .collect();
        if !new.is_empty() {
            if self.known.len() + new.len() > MAX_FILLS {
                self.known.clear();
                self.unsure.clear();
            }
            // If that fails, it is not tried again for each request.
            let seen =
                seen_together(session, idx, &new).unwrap_or_else(|_| vec![Seen::Unsure; new.len()]);
            for ((el, _, fill), seen) in new.into_iter().zip(seen) {
                let key = (el.id, fill);
                let kind = match seen {
                    Seen::Fill(kind) => kind,
                    Seen::Nothing | Seen::Unsure => {
                        self.unsure.insert(key);
                        Some(FillKind::Other)
                    }
                };
                self.known.insert(key, kind);
            }
        }
        let waiting = elements.iter().take(count).filter_map(|el| match &el.kind {
            ElementKind::Shape { fill, .. } => Some((el, (el.id, *fill))),
            _ => None,
        });
        let waiting: Vec<_> = waiting
            .filter(|(_, key)| self.unsure.contains(key))
            .take(MAX_ALONE)
            .collect();
        for (el, key) in waiting {
            self.unsure.remove(&key);
            self.known.insert(key, fill_kind(session, idx, el, key.1)?);
        }
        Ok(())
    }
}

/// Draw slide `idx` once, and tell for each of `new` what its fill is.
fn seen_together(
    session: &DeckSession,
    idx: usize,
    new: &[(&SlideElement, &ShapeKind, Fill)],
) -> Result<Vec<Seen>, WebErrorCode> {
    let mut marked = session.single_slide(idx).map_err(|e| fault(&e))?;
    let done = marked.together(|deck| {
        for (n, (el, _, fill)) in new.iter().enumerate() {
            let [_, _, high, low] = (n as u32 + 1).to_be_bytes();
            deck.set_shape_paragraphs(0, el.id, Vec::new())?;
            deck.set_shape_paint(0, el.id, *fill, Some(([0, high, low, 255], 1.0)))?;
        }
        Ok(())
    });
    done.map_err(|e| fault(&e))?;
    let page = page_of(&marked)?;
    let mut seen = vec![Seen::Nothing; new.len()];
    // What was drawn since the last outline belongs to the next one, or to a picture.
    let mut special = false;
    each_drawn(&page.items, &mut |item| {
        let mark = match item {
            Item::Shape(drawn) => drawn.stroke.as_ref().map(|line| line.color),
            _ => None,
        };
        let n = match mark {
            Some([0, high, low, 255]) => usize::from(high) << 8 | usize::from(low),
            _ => 0,
        };
        let Some(n) = n.checked_sub(1).filter(|n| *n < new.len()) else {
            special |= drawn_kind(item, None).is_some();
            return;
        };
        let (_, shape, fill) = &new[n];
        let own = drawn_kind(item, *fill);
        seen[n] = match seen[n] {
            // The outline and the picture are one thing, so they are of one shape.
            Seen::Nothing if own.is_some() => Seen::Fill(own),
            Seen::Nothing if special || (!is_solid(item) && is_left_out(shape, *fill)) => {
                Seen::Unsure
            }
            Seen::Nothing => Seen::Fill(None),
            Seen::Fill(None) if special || own.is_some() => Seen::Unsure,
            known => known,
        };
        special = false;
    });
    Ok(seen)
}

/// Without a name the text has the font of its theme.
fn font_named(name: &str) -> Option<Arc<str>> {
    (!name.is_empty()).then(|| name.into())
}

fn restyle(paragraphs: &mut [TextParagraph], change: &LookChange) {
    for p in paragraphs {
        if let LookChange::Side(side) = change {
            p.align = align_of(*side);
        }
        for run in &mut p.runs {
            match change {
                LookChange::Font(name) => run.font.latin = font_named(name),
                LookChange::ArabicFont(name) => run.font.arabic = font_named(name),
                LookChange::Size(size) => run.font_size = *size as f32 / 10.0,
                LookChange::SizeStep(larger) => {
                    let size = tenths(run.font_size);
                    let next = stepped(size, *larger);
                    if next != size {
                        run.font_size = next as f32 / 10.0;
                    }
                }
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
) -> Result<(), WebErrorCode> {
    if !change.is_valid() {
        return Err(WebErrorCode::Limit);
    }
    if matches!(change, LookChange::Dashed(_) | LookChange::AutoColor) {
        return Err(WebErrorCode::Unsupported);
    }
    let el = session
        .slide(idx)
        .and_then(|slide| slide.element(id))
        .ok_or(WebErrorCode::Conflict)?;
    let stroke = el.kind.outline().ok_or(WebErrorCode::Unsupported)?;
    let (fill, paragraphs) = match &el.kind {
        ElementKind::Shape {
            fill, paragraphs, ..
        } => (*fill, paragraphs.as_slice()),
        // A connector.
        _ if change.is_for_connector() => (None, &[][..]),
        _ => return Err(WebErrorCode::Unsupported),
    };
    let paint = match change {
        LookChange::Fill(color) => {
            let fill = plain_fill(session, idx, el, *color, fill)?;
            Some((fill, stroke))
        }
        LookChange::Outline(color) => Some((fill, outlined(*color, stroke))),
        LookChange::LineWidth(width) => {
            let (color, now) = stroke.ok_or(WebErrorCode::Unsupported)?;
            // The width of the file can be a little off the one that is shown.
            let next = if hundredths(now) == *width {
                now
            } else {
                *width as f32 / HUNDREDTHS
            };
            Some((fill, Some((color, next))))
        }
        _ => None,
    };
    if let Some((fill, outline)) = paint {
        return session
            .set_shape_paint(idx, id, fill, outline)
            .map_err(|e| fault(&e));
    }
    let mut next = paragraphs.to_vec();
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
    if next == paragraphs {
        return Ok(());
    }
    session
        .set_shape_paragraphs(idx, id, next)
        .map_err(|e| fault(&e))
}

fn hash_color(buf: &mut Vec<u8>, color: Option<[u8; 4]>) {
    buf.push(u8::from(color.is_some()));
    buf.extend_from_slice(&color.unwrap_or_default());
}

/// The outline of a shape or the line of a connector, for a fingerprint.
pub(crate) fn hash_outline(buf: &mut Vec<u8>, outline: Outline) {
    hash_color(buf, outline.map(|(color, _)| color));
    let width = outline.map_or(0.0, |(_, width)| width);
    buf.extend_from_slice(&width.to_bits().to_le_bytes());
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
    hash_color(buf, *fill);
    hash_outline(buf, *stroke);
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
