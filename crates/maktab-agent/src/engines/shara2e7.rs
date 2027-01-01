//! Presentations (`.pptx`) with the Shara2e7 engine.
use super::{
    decode, encode, invalid, missing, not_kept, reads_rtl, sha256, too_large, unit, unreadable,
    unsupported, Hits, Reply,
};
use maktab_protocol::agents::{
    hex, hex_color, parse_hex_color, shorten, AgentError, AgentErrorCode, Axis, ChangeEffect,
    CommentTarget, DocumentItem, EngineEdit, PartRange, RevertStep, SeedShape, Shara2e7Mutation,
    Shara2e7Seed, Shara2e7StylePatch, Shara2e7StyleTarget, Shift, SlideAspectKind, StylePatch,
    TargetPath, UnitChange, UnitDigest, OUTLINE_CHARS,
};
use serde::{Deserialize, Serialize};
use shara2e7_core::{
    diagram::SmartArt,
    edit::{
        Arrived, Background, DeckSession, Design, EditableSlide, ElementKind, ShapeKind,
        SlideAspect, SlideElement, SlideLayoutKind, Stack, TextAlign, TextParagraph, TextRun,
    },
    write::write_pptx_bytes,
    Box2,
};
use std::fmt::Write as _;

/// Longest copy of a deleted object or slide that undo keeps.
const MAX_COPY: usize = 4 * 1024 * 1024;
/// Text size of new shapes, in points.
const TEXT_PT: f32 = 18.0;
const SHAPE_FILL: [u8; 4] = [219, 234, 254, 255];
const SHAPE_LINE: ([u8; 4], f32) = ([37, 99, 235, 255], 1.5);

const LAYOUTS: [(&str, SlideLayoutKind); 7] = [
    ("blank", SlideLayoutKind::Blank),
    ("title", SlideLayoutKind::Title),
    ("title_and_content", SlideLayoutKind::TitleAndContent),
    ("section_header", SlideLayoutKind::SectionHeader),
    ("two_content", SlideLayoutKind::TwoContent),
    ("comparison", SlideLayoutKind::Comparison),
    ("title_only", SlideLayoutKind::TitleOnly),
];

/// What undo needs to put a place back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Before {
    Shape {
        /// The fill and the line, after a style change.
        paint: Option<Paint>,
        text: Vec<OldParagraph>,
        bounds: [f32; 4],
    },
    Bounds([f32; 4]),
    /// A deleted object, as the editor copies it.
    Element {
        copy: String,
        bounds: [f32; 4],
        place: usize,
    },
    /// A deleted slide.
    Slide(String),
    Moved {
        from: usize,
        to: usize,
    },
    Notes(String),
    Background([u8; 4]),
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Paint {
    fill: Option<[u8; 4]>,
    line: Option<([u8; 4], f32)>,
}

#[derive(Serialize, Deserialize)]
struct OldParagraph {
    align: u8,
    rtl: bool,
    runs: Vec<OldRun>,
}

#[derive(Serialize, Deserialize)]
struct OldRun {
    text: String,
    /// Bold, italic, underlined and struck through.
    flags: [bool; 4],
    size: f32,
    color: [u8; 4],
    latin: Option<String>,
    arabic: Option<String>,
}

const ALIGNS: [TextAlign; 5] = [
    TextAlign::Left,
    TextAlign::Center,
    TextAlign::Right,
    TextAlign::Justify,
    TextAlign::Distribute,
];

/// The engine's own words are not for agents, because they may name what is in the file.
fn done<T, E>(result: Result<T, E>) -> Reply<T> {
    result.map_err(|_| unsupported("the presentation can't take this change"))
}

fn lost() -> AgentError {
    AgentErrorCode::NotReversible.into()
}

fn open(bytes: &[u8]) -> Reply<DeckSession> {
    let deck = shara2e7_core::open(bytes).map_err(|_| unreadable())?;
    if deck.any_truncated() {
        return Err(too_large());
    }
    let opened = DeckSession::import(&deck, |_| {
        Err(std::io::Error::other("this slide would become a picture").into())
    });
    match opened {
        Ok((session, false)) => Ok(session),
        _ => Err(unsupported("a slide of this presentation can't be edited")),
    }
}

fn open_to_edit(bytes: &[u8]) -> Reply<DeckSession> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let deck = shara2e7_core::open(bytes).map_err(|_| unreadable())?;
        let policy =
            shara2e7_core::protection::Protection::read(&deck).map_err(|_| unreadable())?;
        if policy.requires_verifier() {
            return Err(super::locked(
                "the presentation needs a password for changes",
            ));
        }
    }
    open(bytes)
}

/// The words of a presentation, to compare two states of it.
fn words(session: &DeckSession) -> Vec<(String, Vec<String>)> {
    session
        .slides()
        .iter()
        .map(|slide| {
            let texts = slide.elements.iter().map(element_text).collect();
            (slide.notes.trim_end().to_owned(), texts)
        })
        .collect()
}

/// Write, read back and compare.
fn save(session: &DeckSession) -> Reply<Vec<u8>> {
    let bytes = done(write_pptx_bytes(session))?;
    if words(session) == words(&open(&bytes)?) {
        Ok(bytes)
    } else {
        Err(not_kept())
    }
}

fn text_of(paragraphs: &[TextParagraph]) -> String {
    let lines: Vec<String> = paragraphs.iter().map(TextParagraph::plain_text).collect();
    lines.join("\n")
}

/// The labels of a diagram, one after the other.
fn labels_of(art: &SmartArt) -> String {
    let labels: Vec<&str> = art.nodes().iter().map(|node| node.text.as_str()).collect();
    labels.join("\n")
}

fn element_text(element: &SlideElement) -> String {
    match &element.kind {
        ElementKind::Shape { paragraphs, .. } => text_of(paragraphs),
        ElementKind::Table { rows, .. } => {
            let rows = rows.iter().map(|row| {
                let cells: Vec<String> = row.cells.iter().map(|c| text_of(&c.paragraphs)).collect();
                cells.join("\t")
            });
            rows.collect::<Vec<_>>().join("\n")
        }
        ElementKind::Image { alt, .. } => alt.clone(),
        ElementKind::Chart(_) => element.description().to_owned(),
        ElementKind::SmartArt(art) => labels_of(art),
        ElementKind::Kept { name, .. } => name.clone(),
    }
}

const fn element_kind(element: &SlideElement) -> &'static str {
    match element.kind {
        ElementKind::Shape { .. } => "shape",
        ElementKind::Table { .. } => "table",
        ElementKind::Image { .. } => "picture",
        ElementKind::Chart(_) => "chart",
        ElementKind::SmartArt(_) => "diagram",
        ElementKind::Kept { .. } => "object",
    }
}

fn slide_path(slide: usize) -> TargetPath {
    TargetPath::new(Axis::Slide, slide as u32)
}

fn shape_path(slide: usize, place: usize) -> TargetPath {
    slide_path(slide).at(Axis::Shape, place as u32)
}

fn slide_at(session: &DeckSession, slide: u32) -> Reply<&EditableSlide> {
    session
        .slide(slide as usize)
        .ok_or_else(|| missing("there is no such slide"))
}

/// The place of an object in the order of its slide.
fn shape_at(session: &DeckSession, slide: u32, id: u64) -> Reply<(usize, &SlideElement)> {
    slide_at(session, slide)?
        .elements
        .iter()
        .enumerate()
        .find(|(_, element)| element.id == id)
        .ok_or_else(|| missing("there is no such shape"))
}

fn paragraphs_of(element: &SlideElement) -> Reply<&[TextParagraph]> {
    match &element.kind {
        ElementKind::Shape { paragraphs, .. } => Ok(paragraphs),
        _ => Err(unsupported("only shapes and text boxes can be changed")),
    }
}

const fn sides(bounds: Box2) -> [f32; 4] {
    [bounds.x, bounds.y, bounds.w, bounds.h]
}

const fn rect([x, y, w, h]: [f32; 4]) -> Box2 {
    Box2 { x, y, w, h }
}

/// Slides are measured in points outside, and in pixels in the engine.
fn from_points(x: f32, y: f32, width: f32, height: f32) -> Reply<Box2> {
    let sizes = [x, y, width, height];
    let fits = sizes.iter().all(|v| v.is_finite() && v.abs() <= 4_000.0);
    if !fits || width <= 0.0 || height <= 0.0 {
        return Err(invalid("the size or place is out of range"));
    }
    Ok(rect(sizes.map(|v| v * 4.0 / 3.0)))
}

fn points(px: f32) -> f32 {
    px * 0.75
}

fn paint_of(element: &SlideElement) -> Option<Paint> {
    let line = element.kind.outline()?;
    let fill = match &element.kind {
        ElementKind::Shape { fill, .. } => *fill,
        _ => None,
    };
    Some(Paint { fill, line })
}

fn old_text(paragraphs: &[TextParagraph]) -> Vec<OldParagraph> {
    paragraphs
        .iter()
        .map(|p| OldParagraph {
            align: ALIGNS.iter().position(|a| *a == p.align).unwrap_or(0) as u8,
            rtl: p.rtl,
            runs: p
                .runs
                .iter()
                .map(|r| OldRun {
                    text: r.text.clone(),
                    flags: [r.bold, r.italic, r.underline, r.strike],
                    size: r.font_size,
                    color: r.color,
                    latin: r.font.latin.as_ref().map(ToString::to_string),
                    arabic: r.font.arabic.as_ref().map(ToString::to_string),
                })
                .collect(),
        })
        .collect()
}

/// Cut the text of a paragraph where it was cut before, with the old look of each part.
fn old_runs(now: &TextParagraph, old: &[OldRun]) -> Vec<TextRun> {
    let mut from = 0;
    old.iter()
        .map(|was| {
            let mut at = 0;
            let model = now.runs.iter().find(|run| {
                at += run.text.len();
                at > from
            });
            from += was.text.len();
            let mut run = model
                .or(now.runs.last())
                .cloned()
                .unwrap_or_else(|| TextRun::plain("", was.size));
            run.text.clone_from(&was.text);
            [run.bold, run.italic, run.underline, run.strike] = was.flags;
            run.font_size = was.size;
            run.color = was.color;
            run.font.latin = was.latin.as_deref().map(Into::into);
            run.font.arabic = was.arabic.as_deref().map(Into::into);
            run
        })
        .collect()
}

fn restore_text(now: &[TextParagraph], old: &[OldParagraph]) -> Reply<Vec<TextParagraph>> {
    let line = |p: &OldParagraph| p.runs.iter().map(|r| r.text.as_str()).collect::<String>();
    let text = old.iter().map(line).collect::<Vec<_>>().join("\n");
    let mut back = if text_of(now) == text {
        now.to_vec()
    } else {
        let rtl = old.first().is_some_and(|p| p.rtl);
        TextParagraph::reconcile(now, &text, TEXT_PT, rtl).map_err(|_| lost())?
    };
    if back.len() != old.len() {
        return Err(lost());
    }
    for (paragraph, was) in back.iter_mut().zip(old) {
        paragraph.align = ALIGNS.get(was.align as usize).copied().unwrap_or_default();
        paragraph.rtl = was.rtl;
        if !was.runs.is_empty() {
            paragraph.runs = old_runs(paragraph, &was.runs);
        }
    }
    Ok(back)
}

fn turn(paragraph: &mut TextParagraph, rtl: bool) {
    if paragraph.rtl != rtl {
        paragraph.rtl = rtl;
        paragraph.align = match paragraph.align {
            TextAlign::Left => TextAlign::Right,
            TextAlign::Right => TextAlign::Left,
            other => other,
        };
    }
}

/// Replace the text of a shape. Lines that stay keep their look, and new ones read in the
/// direction of their language.
fn set_text(session: &mut DeckSession, slide: usize, id: u64, text: &str) -> Reply<()> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let (_, element) = shape_at(session, slide as u32, id)?;
    let old = paragraphs_of(element)?;
    let size = old
        .iter()
        .flat_map(|p| &p.runs)
        .map(|r| r.font_size)
        .next()
        .unwrap_or(TEXT_PT);
    let rtl = reads_rtl(&text).unwrap_or_else(|| old.first().is_some_and(|p| p.rtl));
    let kept: Vec<String> = old.iter().map(TextParagraph::plain_text).collect();
    let mut new = done(TextParagraph::reconcile(old, &text, size, rtl))?;
    for paragraph in &mut new {
        let line = paragraph.plain_text();
        if let Some(rtl) = reads_rtl(&line).filter(|_| !kept.contains(&line)) {
            turn(paragraph, rtl);
        }
    }
    done(session.set_shape_paragraphs(slide, id, new))
}

fn text_box(session: &mut DeckSession, slide: usize, area: [f32; 4], text: &str) -> Reply<()> {
    let (w, h) = (session.width(), session.height());
    let bounds = rect([area[0] * w, area[1] * h, area[2] * w, area[3] * h]);
    add_shape(session, slide, "text_box", bounds, text).map(|_| ())
}

fn add_shape(
    session: &mut DeckSession,
    slide: usize,
    kind: &str,
    bounds: Box2,
    text: &str,
) -> Reply<u64> {
    let shape =
        match kind {
            "text_box" => ShapeKind::TextBox,
            "rectangle" => ShapeKind::Rect,
            "rounded_rectangle" => ShapeKind::RoundRect,
            "ellipse" => ShapeKind::Ellipse,
            "diamond" => ShapeKind::Diamond,
            "line" => ShapeKind::Line,
            "arrow" => ShapeKind::Arrow,
            _ => return Err(invalid(
                "kind is text_box, rectangle, rounded_rectangle, ellipse, diamond, line or arrow",
            )),
        };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let bare = matches!(shape, ShapeKind::TextBox);
    let line = matches!(shape, ShapeKind::Line);
    let default = reads_rtl(&text).unwrap_or(false);
    let paragraphs = text
        .split('\n')
        .map(|line| {
            let mut paragraph =
                TextParagraph::plain(line, TEXT_PT, reads_rtl(line).unwrap_or(default));
            if !bare {
                paragraph.align = TextAlign::Center;
            }
            paragraph
        })
        .collect();
    let kind = ElementKind::Shape {
        shape,
        fill: (!bare && !line).then_some(SHAPE_FILL),
        stroke: (!bare).then_some(SHAPE_LINE),
        paragraphs,
    };
    done(session.add_element(slide, bounds, kind))
}

fn layout(name: &str) -> Reply<SlideLayoutKind> {
    LAYOUTS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, layout)| *layout)
        .ok_or_else(|| {
            invalid(
                "layout is blank, title, title_and_content, section_header, two_content, \
                 comparison or title_only",
            )
        })
}

struct NewSlide<'a> {
    layout: SlideLayoutKind,
    title: Option<&'a str>,
    body: &'a str,
    notes: Option<&'a str>,
}

impl NewSlide<'_> {
    fn rtl(&self, session: Option<&DeckSession>) -> bool {
        let own = self.title.and_then(reads_rtl).or(reads_rtl(self.body));
        own.or_else(|| {
            let mut slides = session?.slides().iter().rev();
            slides.find_map(|s| s.elements.iter().find_map(|e| reads_rtl(&element_text(e))))
        })
        .unwrap_or(false)
    }

    /// Put the texts in the places of the layout, and remove places that stay empty, because
    /// their sample text would be real text in the file.
    fn fill(&self, session: &mut DeckSession, at: usize) -> Reply<()> {
        let places: Vec<(u64, bool, f32)> = slide_at(session, at as u32)?
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Shape { .. }))
            .filter(|e| !element_text(e).trim().is_empty())
            .map(|e| (e.id, e.is_title(), e.bounds.h))
            .collect();
        let title = places.iter().find(|p| p.1).or(places.first()).map(|p| p.0);
        let body = places
            .iter()
            .filter(|p| Some(p.0) != title)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|p| p.0);
        let texts = [
            (title, self.title, [0.06, 0.08, 0.88, 0.14]),
            (body, Some(self.body), [0.06, 0.26, 0.88, 0.62]),
        ];
        let mut used = Vec::new();
        for (place, text, area) in texts {
            let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
                continue;
            };
            match place {
                Some(id) => {
                    set_text(session, at, id, text)?;
                    used.push(id);
                }
                None => text_box(session, at, area, text)?,
            }
        }
        for (id, _, _) in places {
            if !used.contains(&id) {
                done(session.delete_element(at, id))?;
            }
        }
        if let Some(notes) = self.notes {
            done(session.set_slide_notes(at, notes.to_owned()))?;
        }
        Ok(())
    }
}

/// Insert a slide so that it is number `at`.
fn insert_slide(session: &mut DeckSession, at: usize, new: &NewSlide<'_>) -> Reply<()> {
    let rtl = new.rtl(Some(session));
    let after = at.saturating_sub(1);
    let made = done(session.add_slide(Some(after), new.layout, rtl))?;
    if made != at {
        done(session.move_slide(made, at))?;
    }
    new.fill(session, at)
}

pub(super) fn create(seed: &Shara2e7Seed) -> Reply<Vec<u8>> {
    if seed.slides.len() > 200 {
        return Err(too_large());
    }
    let aspect = match seed.aspect {
        SlideAspectKind::Widescreen16x9 => SlideAspect::Widescreen16x9,
        SlideAspectKind::Standard4x3 => SlideAspect::Standard4x3,
    };
    let mut session = done(DeckSession::new_blank(aspect))?;
    for (at, slide) in seed.slides.iter().enumerate() {
        let body = slide.body_lines.join("\n");
        let usual = match (&slide.title, body.is_empty()) {
            (None, true) => "blank",
            (Some(_), true) => "title_only",
            _ => "title_and_content",
        };
        let new = NewSlide {
            layout: layout(slide.layout.as_deref().unwrap_or(usual))?,
            title: slide.title.as_deref(),
            body: &body,
            notes: slide.notes.as_deref(),
        };
        if at == 0 {
            session = done(DeckSession::new_with_layout(
                aspect,
                new.layout,
                new.rtl(None),
            ))?;
            new.fill(&mut session, 0)?;
        } else {
            insert_slide(&mut session, at, &new)?;
        }
        for shape in &slide.shapes {
            let SeedShape {
                kind,
                x_pt,
                y_pt,
                width_pt,
                height_pt,
                text,
            } = shape;
            let bounds = from_points(*x_pt, *y_pt, *width_pt, *height_pt)?;
            add_shape(&mut session, at, kind, bounds, text)?;
        }
        if let Some(color) = &slide.background_hex {
            let [r, g, b] = parse_hex_color(color).ok_or_else(|| invalid("colours are #RRGGBB"))?;
            done(session.set_slide_background(at, [r, g, b, 255]))?;
        }
    }
    save(&session)
}

fn shape_item(slide: usize, place: usize, element: &SlideElement) -> DocumentItem {
    let text = element_text(element);
    let mut item = DocumentItem::new(shape_path(slide, place), element_kind(element), text);
    item.id = Some(element.id);
    item.bounds = Some(sides(element.bounds).map(points));
    item
}

fn slide_item(session: &DeckSession, at: usize, slide: &EditableSlide) -> DocumentItem {
    let title = slide
        .elements
        .iter()
        .find(|e| e.is_title())
        .or_else(|| {
            let mut elements = slide.elements.iter();
            elements.find(|e| !element_text(e).trim().is_empty())
        })
        .map(element_text)
        .unwrap_or_default();
    let title = shorten(&title, OUTLINE_CHARS);
    let mut item = DocumentItem::new(slide_path(at), "slide", title);
    item.size = Some((points(session.width()), points(session.height())));
    item
}

pub(super) fn outline(bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
    let session = open(bytes)?;
    let slides = session.slides().iter().enumerate();
    Ok(slides
        .map(|(at, slide)| slide_item(&session, at, slide))
        .collect())
}

pub(super) fn read(bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
    let PartRange::Slide { slide_index } = part else {
        return Err(invalid("read one slide of this presentation"));
    };
    let session = open(bytes)?;
    let at = *slide_index as usize;
    let Some(slide) = session.slide(at) else {
        return Ok(Vec::new());
    };
    let mut items = vec![slide_item(&session, at, slide)];
    for (place, element) in slide.elements.iter().enumerate() {
        items.push(shape_item(at, place, element));
    }
    if !slide.notes.trim().is_empty() {
        let target = slide_path(at).at(Axis::Notes, 0);
        items.push(DocumentItem::new(target, "notes", slide.notes.as_str()));
    }
    Ok(items)
}

pub(super) fn search(bytes: &[u8], hits: &mut Hits) -> Reply<()> {
    let session = open(bytes)?;
    for (at, slide) in session.slides().iter().enumerate() {
        for (place, element) in slide.elements.iter().enumerate() {
            hits.look_in(&shape_path(at, place), &element_text(element));
        }
        hits.look_in(&slide_path(at).at(Axis::Notes, 0), &slide.notes);
    }
    Ok(())
}

pub(super) fn locate(bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
    let CommentTarget::Shape {
        slide_index,
        shape_id,
    } = target
    else {
        return Err(invalid("comment on a shape in this presentation"));
    };
    let session = open(bytes)?;
    let (place, _) = shape_at(&session, *slide_index, *shape_id)?;
    Ok(shape_path(*slide_index as usize, place))
}

/// The new order after one place moved.
fn moved_order(count: usize, from: usize, to: usize) -> Vec<u32> {
    let mut order: Vec<u32> = (0..count as u32).collect();
    let moved = order.remove(from);
    order.insert(to, moved);
    order
}

pub(super) fn change(bytes: &[u8], edit: &Shara2e7Mutation) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let changes = match edit {
        Shara2e7Mutation::AddSlide {
            index,
            layout: name,
            title,
            body,
            notes,
        } => {
            let count = session.slide_count();
            let at = index.map_or(count, |index| index as usize);
            if at > count {
                return Err(missing("the place is after the end"));
            }
            let new = NewSlide {
                layout: layout(name)?,
                title: title.as_deref(),
                body: body.as_deref().unwrap_or_default(),
                notes: notes.as_deref(),
            };
            insert_slide(&mut session, at, &new)?;
            vec![UnitChange::new(slide_path(at), ChangeEffect::Created).moving(1)]
        }
        Shara2e7Mutation::DeleteSlide { slide_index } => {
            let at = *slide_index as usize;
            slide_at(&session, *slide_index)?;
            if session.slide_count() == 1 {
                return Err(invalid("a presentation needs one slide"));
            }
            let copy = session.copy_slides(&[at]).ok().map(|copied| copied.html);
            done(session.delete_slide(at))?;
            let change = UnitChange::new(slide_path(at), ChangeEffect::Removed).moving(1);
            vec![match copy.filter(|copy| copy.len() <= MAX_COPY) {
                Some(copy) => change.with_before(encode(&Before::Slide(copy))?),
                None => change,
            }]
        }
        Shara2e7Mutation::MoveSlide {
            from_index,
            to_index,
        } => {
            slide_at(&session, *from_index)?;
            slide_at(&session, *to_index)?;
            let (from, to) = (*from_index as usize, *to_index as usize);
            if from == to {
                Vec::new()
            } else {
                done(session.move_slide(from, to))?;
                let mut change = UnitChange::new(slide_path(to), ChangeEffect::Reordered);
                change.shifts.push(Shift::order(
                    TargetPath::ROOT,
                    Axis::Slide,
                    moved_order(session.slide_count(), from, to),
                ));
                vec![change.with_before(encode(&Before::Moved { from, to })?)]
            }
        }
        Shara2e7Mutation::AddShape {
            slide_index,
            kind,
            x_pt,
            y_pt,
            width_pt,
            height_pt,
            text,
        } => {
            let place = slide_at(&session, *slide_index)?.elements.len();
            let at = *slide_index as usize;
            let bounds = from_points(*x_pt, *y_pt, *width_pt, *height_pt)?;
            let text = text.as_deref().unwrap_or_default();
            add_shape(&mut session, at, kind, bounds, text)?;
            vec![UnitChange::new(shape_path(at, place), ChangeEffect::Created).moving(1)]
        }
        Shara2e7Mutation::UpdateShapeText {
            slide_index,
            shape_id,
            text,
        } => {
            let (place, element) = shape_at(&session, *slide_index, *shape_id)?;
            let old = paragraphs_of(element)?;
            if text_of(old) == *text {
                Vec::new()
            } else {
                let before = Before::Shape {
                    paint: None,
                    text: old_text(old),
                    bounds: sides(element.bounds),
                };
                let at = *slide_index as usize;
                set_text(&mut session, at, *shape_id, text)?;
                let change = UnitChange::new(shape_path(at, place), ChangeEffect::Changed);
                vec![change.with_before(encode(&before)?)]
            }
        }
        Shara2e7Mutation::MoveResizeShape {
            slide_index,
            shape_id,
            x_pt,
            y_pt,
            width_pt,
            height_pt,
        } => {
            let (place, element) = shape_at(&session, *slide_index, *shape_id)?;
            let old = element.bounds;
            let new = from_points(*x_pt, *y_pt, *width_pt, *height_pt)?;
            if old == new {
                Vec::new()
            } else {
                let at = *slide_index as usize;
                done(session.resize_element(at, *shape_id, new))?;
                let change = UnitChange::new(shape_path(at, place), ChangeEffect::Changed);
                vec![change.with_before(encode(&Before::Bounds(sides(old)))?)]
            }
        }
        Shara2e7Mutation::DeleteShape {
            slide_index,
            shape_id,
        } => {
            let (place, element) = shape_at(&session, *slide_index, *shape_id)?;
            let bounds = sides(element.bounds);
            let at = *slide_index as usize;
            let copy = session.copy_elements(at, &[*shape_id]);
            let copy = copy.ok().map(|copied| copied.html);
            done(session.delete_element(at, *shape_id))?;
            let change = UnitChange::new(shape_path(at, place), ChangeEffect::Removed).moving(1);
            vec![match copy.filter(|copy| copy.len() <= MAX_COPY) {
                Some(copy) => change.with_before(encode(&Before::Element {
                    copy,
                    bounds,
                    place,
                })?),
                None => change,
            }]
        }
        Shara2e7Mutation::SetSpeakerNotes { slide_index, notes } => {
            let old = slide_at(&session, *slide_index)?.notes.clone();
            if old == *notes {
                Vec::new()
            } else {
                let at = *slide_index as usize;
                done(session.set_slide_notes(at, notes.clone()))?;
                let target = slide_path(at).at(Axis::Notes, 0);
                let change = UnitChange::new(target, ChangeEffect::Changed);
                vec![change.with_before(encode(&Before::Notes(old))?)]
            }
        }
    };
    Ok(EngineEdit {
        bytes: save(&session)?,
        changes,
        before_style: None,
    })
}

/// A colour with this opacity. `none` removes it.
fn ink(text: &Option<String>, alpha: u8) -> Reply<Option<Option<[u8; 4]>>> {
    match text.as_deref() {
        None => Ok(None),
        Some("none") => Ok(Some(None)),
        Some(text) => match parse_hex_color(text) {
            Some([r, g, b]) => Ok(Some(Some([r, g, b, alpha]))),
            None => Err(invalid("colours are #RRGGBB")),
        },
    }
}

fn new_paint(patch: &Shara2e7StylePatch, old: Paint) -> Reply<Paint> {
    let opacity = match patch.opacity {
        Some(value) if !(0.0..=1.0).contains(&value) => {
            return Err(invalid("opacity is from 0 to 1"));
        }
        value => value.map(|value| (value * 255.0).round() as u8),
    };
    let alpha = opacity.unwrap_or_else(|| old.fill.map_or(255, |color| color[3]));
    let mut fill = ink(&patch.fill_color_hex, alpha)?.unwrap_or(old.fill);
    if let (Some(alpha), Some(color)) = (opacity, &mut fill) {
        color[3] = alpha;
    }
    if opacity.is_some() && fill.is_none() {
        return Err(invalid("opacity needs a fill"));
    }
    let width = match patch.stroke_width_pt {
        Some(value) if !(0.0..=200.0).contains(&value) => {
            return Err(invalid("a size is out of range"));
        }
        value => value.map(|value| value * 4.0 / 3.0),
    };
    let old_line = old.line.map_or(255, |(color, _)| color[3]);
    let color = ink(&patch.stroke_color_hex, old_line)?.unwrap_or(old.line.map(|line| line.0));
    let line = match (color, width) {
        (_, Some(width)) if width <= 0.0 => None,
        (Some(color), width) => {
            let old = old.line.map_or(SHAPE_LINE.1, |line| line.1);
            Some((color, width.unwrap_or(old)))
        }
        (None, Some(width)) if patch.stroke_color_hex.is_none() => Some((SHAPE_LINE.0, width)),
        (None, _) => None,
    };
    Ok(Paint { fill, line })
}

fn new_text(patch: &Shara2e7StylePatch, old: &[TextParagraph]) -> Reply<Vec<TextParagraph>> {
    let direction = match patch.direction.as_deref() {
        None => None,
        Some("rtl") => Some(Some(true)),
        Some("ltr") => Some(Some(false)),
        Some("auto") => Some(None),
        Some(_) => return Err(invalid("direction is rtl, ltr or auto")),
    };
    if patch
        .font_size_pt
        .is_some_and(|size| !(1.0..=400.0).contains(&size))
    {
        return Err(invalid("a size is out of range"));
    }
    let font = patch.font_family.as_deref();
    if font.is_some_and(|font| font.is_empty() || font.len() > 100) {
        return Err(invalid("the font name is empty or too long"));
    }
    let color = match patch.text_color_hex.as_deref() {
        None => None,
        Some(text) => Some(parse_hex_color(text).ok_or_else(|| invalid("colours are #RRGGBB"))?),
    };
    let mut new = old.to_vec();
    for paragraph in &mut new {
        if let Some(direction) = direction {
            let text = paragraph.plain_text();
            if let Some(rtl) = direction.or_else(|| reads_rtl(&text)) {
                turn(paragraph, rtl);
            }
        }
        let (start, end) = if paragraph.rtl {
            (TextAlign::Right, TextAlign::Left)
        } else {
            (TextAlign::Left, TextAlign::Right)
        };
        match patch.alignment.as_deref() {
            None => {}
            Some("start") => paragraph.align = start,
            Some("end") => paragraph.align = end,
            Some("center") => paragraph.align = TextAlign::Center,
            Some("justify") => paragraph.align = TextAlign::Justify,
            Some(_) => return Err(invalid("alignment is start, center, end or justify")),
        }
        for run in &mut paragraph.runs {
            run.bold = patch.bold.unwrap_or(run.bold);
            run.italic = patch.italic.unwrap_or(run.italic);
            run.font_size = patch.font_size_pt.unwrap_or(run.font_size);
            if let Some([r, g, b]) = color {
                run.color = [r, g, b, run.color[3]];
            }
            if let Some(font) = font {
                run.font.latin = Some(font.into());
                run.font.arabic = Some(font.into());
            }
        }
    }
    Ok(new)
}

/// The old values of the fields a patch changes.
fn old_style(
    patch: &Shara2e7StylePatch,
    slide: &EditableSlide,
    shape: Option<(Paint, &[TextParagraph])>,
) -> StylePatch {
    let hex = |[r, g, b, _]: [u8; 4]| hex_color([r, g, b]);
    let or_none = |color: Option<[u8; 4]>| color.map_or_else(|| "none".to_owned(), hex);
    let mut old = Shara2e7StylePatch::new(patch.target.clone());
    let background = patch.background_color_hex.as_ref();
    old.background_color_hex = background.map(|_| hex(slide.background));
    if let Some((paint, paragraphs)) = shape {
        let fill = patch.fill_color_hex.as_ref();
        old.fill_color_hex = fill.map(|_| or_none(paint.fill));
        let stroke = patch.stroke_color_hex.as_ref();
        old.stroke_color_hex = stroke.map(|_| or_none(paint.line.map(|line| line.0)));
        old.stroke_width_pt = patch
            .stroke_width_pt
            .map(|_| paint.line.map_or(0.0, |line| points(line.1)));
        old.opacity = patch
            .opacity
            .and(paint.fill)
            .map(|color| f32::from(color[3]) / 255.0);
        if let Some(paragraph) = paragraphs.first() {
            let start = if paragraph.rtl {
                TextAlign::Right
            } else {
                TextAlign::Left
            };
            let align = match paragraph.align {
                TextAlign::Center => "center",
                TextAlign::Justify | TextAlign::Distribute => "justify",
                align if align == start => "start",
                _ => "end",
            };
            let direction = if paragraph.rtl { "rtl" } else { "ltr" };
            old.alignment = patch.alignment.as_ref().map(|_| align.to_owned());
            old.direction = patch.direction.as_ref().map(|_| direction.to_owned());
        }
        if let Some(run) = paragraphs.iter().flat_map(|p| &p.runs).next() {
            old.bold = patch.bold.map(|_| run.bold);
            old.italic = patch.italic.map(|_| run.italic);
            old.font_size_pt = patch.font_size_pt.map(|_| run.font_size);
            old.text_color_hex = patch.text_color_hex.as_ref().map(|_| hex(run.color));
            old.font_family = patch
                .font_family
                .as_ref()
                .and(run.font.latin.as_ref())
                .map(ToString::to_string);
        }
    }
    StylePatch::Shara2e7(old)
}

/// The one colour of a background, or `None` for a picture or a pattern.
fn plain_background(slide: &EditableSlide) -> Option<[u8; 4]> {
    match &slide.background_fill {
        None => Some(slide.background),
        Some(Background::Solid(color)) => Some(*color),
        Some(_) => None,
    }
}

pub(super) fn style(bytes: &[u8], patch: &Shara2e7StylePatch) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let (changes, before_style) = match &patch.target {
        Shara2e7StyleTarget::Slide { slide_index } => {
            let mut rest = patch.clone();
            rest.background_color_hex = None;
            let color = match (&patch.background_color_hex, rest.is_empty()) {
                (Some(color), true) => parse_hex_color(color),
                _ => return Err(invalid("a slide only takes background_color_hex")),
            };
            let [r, g, b] = color.ok_or_else(|| invalid("colours are #RRGGBB"))?;
            let slide = slide_at(&session, *slide_index)?;
            let old = old_style(patch, slide, None);
            let before = plain_background(slide);
            let at = *slide_index as usize;
            done(session.set_slide_background(at, [r, g, b, 255]))?;
            let target = slide_path(at).at(Axis::Background, 0);
            let change = UnitChange::new(target, ChangeEffect::Changed);
            let change = match before {
                Some(before) => change.with_before(encode(&Before::Background(before))?),
                None => change,
            };
            (vec![change], old)
        }
        Shara2e7StyleTarget::Shape {
            slide_index,
            shape_id,
        } => {
            if patch.background_color_hex.is_some() {
                return Err(invalid("a shape takes fill_color_hex, not a background"));
            }
            let slide = slide_at(&session, *slide_index)?;
            let (place, element) = shape_at(&session, *slide_index, *shape_id)?;
            let text = paragraphs_of(element)?.to_vec();
            let paint = paint_of(element).ok_or_else(lost)?;
            let old = old_style(patch, slide, Some((paint, text.as_slice())));
            let before = Before::Shape {
                paint: Some(paint),
                text: old_text(&text),
                bounds: sides(element.bounds),
            };
            let new = (new_paint(patch, paint)?, new_text(patch, &text)?);
            let at = *slide_index as usize;
            let mut changes = Vec::new();
            if new != (paint, text.clone()) {
                if new.0 != paint {
                    done(session.set_shape_paint(at, *shape_id, new.0.fill, new.0.line))?;
                }
                if new.1 != text {
                    done(session.set_shape_paragraphs(at, *shape_id, new.1))?;
                }
                let change = UnitChange::new(shape_path(at, place), ChangeEffect::Changed);
                changes.push(change.with_before(encode(&before)?));
            }
            (changes, old)
        }
    };
    Ok(EngineEdit {
        bytes: save(&session)?,
        changes,
        before_style: Some(before_style),
    })
}

/// Bring a deleted object back at its place in the order of the slide.
fn restore_element(
    session: &mut DeckSession,
    slide: usize,
    copy: &str,
    bounds: [f32; 4],
    place: usize,
) -> Reply<()> {
    let arrived = session.paste(slide, copy, Design::Keep);
    let Ok(Arrived::Objects(ids)) = arrived else {
        return Err(lost());
    };
    let [id] = ids[..] else {
        return Err(lost());
    };
    done(session.resize_element(slide, id, rect(bounds)))?;
    for _ in 0..slide_at(session, slide as u32)?.elements.len() {
        let (now, _) = shape_at(session, slide as u32, id)?;
        if now <= place {
            break;
        }
        done(session.stack_elements(slide, &[id], Stack::Backward))?;
    }
    Ok(())
}

pub(super) fn revert(bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    let mut session = open_to_edit(bytes)?;
    for step in steps {
        let at = step.target.index(Axis::Slide).ok_or_else(lost)?;
        let slide = at as usize;
        let place = step.target.index(Axis::Shape).map(|place| place as usize);
        if step.effect == ChangeEffect::Created {
            match place {
                Some(place) => {
                    let elements = &slide_at(&session, at)?.elements;
                    let id = elements.get(place).ok_or_else(lost)?.id;
                    done(session.delete_element(slide, id))?;
                }
                None => done(session.delete_slide(slide))?,
            }
            continue;
        }
        let shape = |session: &DeckSession| {
            let element = session.slide(slide)?.elements.get(place?)?;
            Some((element.id, paragraphs_of(element).ok()?.to_vec()))
        };
        match decode::<Before>(step)? {
            Before::Shape {
                paint,
                text,
                bounds,
            } => {
                let (id, now) = shape(&session).ok_or_else(lost)?;
                if let Some(Paint { fill, line }) = paint {
                    done(session.set_shape_paint(slide, id, fill, line))?;
                }
                let back = restore_text(&now, &text)?;
                if back != now {
                    done(session.set_shape_paragraphs(slide, id, back))?;
                }
                done(session.resize_element(slide, id, rect(bounds)))?;
            }
            Before::Bounds(bounds) => {
                let element = slide_at(&session, at)?
                    .elements
                    .get(place.ok_or_else(lost)?);
                let id = element.ok_or_else(lost)?.id;
                done(session.resize_element(slide, id, rect(bounds)))?;
            }
            Before::Element { copy, bounds, .. } => {
                let place = place.ok_or_else(lost)?;
                restore_element(&mut session, slide, &copy, bounds, place)?;
            }
            Before::Slide(copy) => {
                let arrived = session.paste(slide.saturating_sub(1), &copy, Design::Keep);
                let Ok(Arrived::Slides(first, 1)) = arrived else {
                    return Err(lost());
                };
                if first != slide {
                    done(session.move_slide(first, slide))?;
                }
            }
            Before::Moved { from, to } => done(session.move_slide(to, from))?,
            Before::Notes(notes) => done(session.set_slide_notes(slide, notes))?,
            Before::Background(color) => done(session.set_slide_background(slide, color))?,
        }
    }
    save(&session)
}

fn run_look(run: &TextRun) -> String {
    format!(
        "{}{}{}{}|{:.1}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}",
        u8::from(run.bold),
        u8::from(run.italic),
        u8::from(run.underline),
        u8::from(run.strike),
        run.font_size,
        run.color,
        run.font.latin,
        run.font.arabic,
        run.highlight,
        run.baseline,
        run.spacing,
        run.hyperlink.is_some(),
    )
}

fn text_look(paragraphs: &[TextParagraph]) -> String {
    let mut look = String::new();
    for paragraph in paragraphs {
        let _ = write!(
            look,
            "\u{4}{:?}|{}|{:?}|{:?}",
            paragraph.align, paragraph.rtl, paragraph.list, paragraph.space
        );
        let mut last = String::new();
        for run in paragraph.runs.iter().filter(|run| !run.text.is_empty()) {
            let next = run_look(run);
            if next != last {
                let _ = write!(look, "\u{2}{next}\u{3}");
                last = next;
            }
            look.push_str(&run.text);
        }
    }
    look
}

fn element_look(element: &SlideElement) -> String {
    let mut look = format!(
        "{}|{}|{}|{}|{:.1}|{:?}",
        element_kind(element),
        element.is_title(),
        element.groups.len(),
        element.hyperlink.is_some(),
        element.rotation_deg,
        sides(element.bounds).map(|side| (side * 10.0).round() as i64),
    );
    if let Some(Paint { fill, line }) = paint_of(element) {
        let line = line.map(|(color, width)| (color, (width * 10.0).round() as i64));
        let _ = write!(look, "|{fill:?}|{line:?}");
    }
    match &element.kind {
        ElementKind::Shape {
            shape, paragraphs, ..
        } => {
            let _ = write!(look, "|{:?}{}", shape.ready(), text_look(paragraphs));
        }
        ElementKind::Table { rows, .. } => {
            for cell in rows.iter().flat_map(|row| &row.cells) {
                let text = text_look(&cell.paragraphs);
                let _ = write!(look, "\u{5}{:?}{text}", cell.fill);
            }
        }
        ElementKind::Image { bytes, alt, .. } => {
            let _ = write!(look, "|{}|{alt}", hex(&sha256(bytes)));
        }
        ElementKind::Chart(chart) => {
            let _ = write!(look, "|{chart:?}");
        }
        ElementKind::SmartArt(art) => {
            let _ = write!(look, "|{}|{}", art.family().id(), art.rtl);
            for node in art.nodes() {
                let _ = write!(look, "\u{5}{}|{}", node.level, node.text);
            }
        }
        ElementKind::Kept { what, name, .. } => {
            let _ = write!(look, "|{what:?}|{name}");
        }
    }
    look
}

fn background_look(slide: &EditableSlide) -> String {
    match &slide.background_fill {
        Some(Background::Picture { bytes, opacity, .. }) => {
            format!("{}|{opacity}", hex(&sha256(bytes)))
        }
        Some(
            fill @ (Background::Linear { .. }
            | Background::Radial { .. }
            | Background::Pattern { .. }),
        ) => format!("{fill:?}"),
        _ => format!("{:?}", plain_background(slide)),
    }
}

pub(super) fn units(bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    let session = open(bytes)?;
    let mut units = Vec::new();
    for (at, slide) in session.slides().iter().enumerate() {
        let path = slide_path(at);
        let mut inner = vec![
            unit(path.at(Axis::Notes, 0), slide.notes.trim_end()),
            unit(path.at(Axis::Background, 0), &background_look(slide)),
        ];
        for (place, element) in slide.elements.iter().enumerate() {
            inner.push(unit(shape_path(at, place), &element_look(element)));
        }
        let mut whole = format!(
            "{}|{}|{}",
            slide.hidden,
            session.comment_count(at),
            slide.motion.effects.len()
        );
        for part in &inner {
            let _ = write!(whole, "\u{1}{}", part.digest);
        }
        units.push(unit(path, &whole));
        units.append(&mut inner);
    }
    Ok(units)
}

pub(super) fn converted(bytes: &[u8]) -> Reply<Vec<u8>> {
    let session = open(bytes)?;
    let saved = done(shara2e7_core::write::write_odp_bytes(&session, None))?;
    if words(&session) != words(&open(&saved)?) {
        return Err(not_kept());
    }
    Ok(saved)
}
