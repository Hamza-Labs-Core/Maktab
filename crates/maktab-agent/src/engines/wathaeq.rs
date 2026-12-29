//! PDF files (`.pdf`) with the Wathaeq engine.
//!
//! Page text stays as it is. Agents can turn and reorder pages, and add review marks.
use super::{
    decode, encode, invalid, locked, missing, not_kept, too_large, unit, unreadable, unsupported,
    Hits, Reply,
};
use maktab_protocol::agents::{
    hex_color, parse_hex_color, shorten, AgentError, AgentErrorCode, Axis, ChangeEffect,
    CommentTarget, DocumentItem, EngineEdit, PartRange, RevertStep, Shift, StylePatch, TargetPath,
    UnitChange, UnitDigest, WathaeqMutation, WathaeqSeed, WathaeqStylePatch, WathaeqStyleTarget,
    OUTLINE_CHARS,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::sync::Arc;
use wathaeq_core::{
    create::blank, marks::Drawing, Document, EditNotice, EditSession, Error, Limits, Mark,
    MarkKind, NewMark, PageSize, Rect, SaveMode, NOTE_SIZE,
};

const KINDS: [(&str, MarkKind); 9] = [
    ("highlight", MarkKind::Highlight),
    ("underline", MarkKind::Underline),
    ("strikeout", MarkKind::StrikeOut),
    ("squiggly", MarkKind::Squiggly),
    ("note", MarkKind::Note),
    ("rectangle", MarkKind::Rectangle),
    ("ellipse", MarkKind::Oval),
    ("line", MarkKind::Line),
    ("arrow", MarkKind::Arrow),
];
const YELLOW: [u8; 3] = [255, 214, 10];
const RED: [u8; 3] = [220, 38, 38];
/// The words on a proposal without words of its own.
const PROPOSAL: &str = "Proposed redaction / اقتراح حجب";

/// What undo needs to put a place back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Before {
    /// The turn that brings the page back, in degrees.
    Turn(i32),
    /// The order that brings the pages back.
    Order(Vec<usize>),
    Color([u8; 3]),
}

/// The engine's own words are not for agents, because they may name what is in the file.
fn done<T>(result: Result<T, Error>) -> Reply<T> {
    result.map_err(|_| unsupported("the PDF can't take this change"))
}

fn lost() -> AgentError {
    AgentErrorCode::NotReversible.into()
}

fn refused(error: &Error) -> AgentError {
    match error {
        Error::PasswordRequired
        | Error::CertificateRequired { .. }
        | Error::EncryptionUnsupported(_) => locked("the PDF is protected with a password"),
        Error::InputTooLarge { .. } | Error::BudgetExceeded(_) => too_large(),
        _ => unreadable(),
    }
}

fn open(bytes: &[u8]) -> Reply<EditSession> {
    EditSession::open(bytes.to_vec(), Limits::default()).map_err(|error| refused(&error))
}

fn open_to_edit(bytes: &[u8]) -> Reply<EditSession> {
    let session = open(bytes)?;
    match session.comment_notice() {
        EditNotice::Free => Ok(session),
        EditNotice::Truncated => Err(too_large()),
        EditNotice::Signed | EditNotice::Certified(_) => {
            Err(locked("the PDF is signed, and a change would break that"))
        }
        EditNotice::Restricted | EditNotice::Protected => {
            Err(locked("the PDF is protected against changes"))
        }
    }
}

fn marks(session: &EditSession) -> Reply<Vec<Mark>> {
    match session.marks() {
        (marks, false) => Ok(marks),
        _ => Err(too_large()),
    }
}

fn marks_on(session: &EditSession, page: usize) -> Reply<Vec<Mark>> {
    let mut marks = marks(session)?;
    marks.retain(|mark| mark.page == page);
    Ok(marks)
}

type Sheet = (i64, i64, u16);

/// The size of each page as it is shown, and how it is turned.
fn sheets(session: &EditSession) -> Vec<Sheet> {
    let pages = session.base_document().pages().iter();
    pages
        .map(|page| {
            let [width, height] = [page.width, page.height].map(|side| side.round() as i64);
            (width, height, page.rotation % 360)
        })
        .collect()
}

/// Write, read back and compare with these pages.
fn save(session: &EditSession, pages: &[Sheet]) -> Reply<Vec<u8>> {
    let bytes = done(session.save_bytes(SaveMode::Incremental))?;
    let back = open(&bytes)?;
    let said = |session: &EditSession| -> Reply<Vec<_>> {
        let marks = marks(session)?.into_iter();
        Ok(marks
            .map(|mark| (mark.page, mark.kind, mark.color, mark.text))
            .collect())
    };
    if sheets(&back) == pages && said(&back)? == said(session)? {
        Ok(bytes)
    } else {
        Err(not_kept())
    }
}

/// XFDF has no page geometry. Give its marks bounded, temporary A4 pages, and
/// refuse unsupported annotations instead of silently dropping them on save.
#[tracing::instrument(skip_all)]
pub(super) fn annotation_package(bytes: &[u8]) -> Reply<Vec<u8>> {
    use wathaeq_core::marks::exchange;
    if bytes.len() > exchange::MAX_BYTES {
        return Err(too_large());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| unreadable())?;
    let tree = roxmltree::Document::parse_with_options(
        text.trim_start_matches('\u{feff}'),
        roxmltree::ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| unreadable())?;
    let root = tree.root_element();
    let mut children = root.children().filter(|n| n.is_element());
    let list = children.next().ok_or_else(unreadable)?;
    if !root.has_tag_name("xfdf") || !list.has_tag_name("annots") || children.next().is_some() {
        return Err(not_kept());
    }
    let mut pages = 1;
    let mut count = 0;
    for mark in list.children().filter(|n| n.is_element()) {
        let page = mark
            .attribute("page")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(unreadable)?;
        if page >= 256 {
            return Err(too_large());
        }
        pages = pages.max(page + 1);
        count += 1;
    }
    let pdf = done(blank(pages, PageSize::A4, Limits::default()))?;
    if count == 0 {
        return Ok(pdf);
    }
    let mut session = open(&pdf)?;
    if done(exchange::import(&mut session, bytes))? != count {
        return Err(not_kept());
    }
    save(&session, &sheets(&session))
}

#[tracing::instrument(skip_all)]
pub(super) fn annotations(bytes: &[u8]) -> Reply<Vec<u8>> {
    let rows = marks(&open(bytes)?)?;
    if rows.is_empty() {
        return Ok(br#"<xfdf xmlns="http://ns.adobe.com/xfdf/"><annots/></xfdf>"#.to_vec());
    }
    let xml = done(wathaeq_core::marks::exchange::export(&rows, false))?;
    let back = marks(&open(&annotation_package(&xml)?)?)?;
    if !rows
        .iter()
        .map(|m| (m.page, m.kind, m.color, &m.text))
        .eq(back.iter().map(|m| (m.page, m.kind, m.color, &m.text)))
    {
        return Err(not_kept());
    }
    Ok(xml)
}

fn page_path(page: usize) -> TargetPath {
    TargetPath::new(Axis::Page, page as u32)
}

fn mark_path(page: usize, mark: usize) -> TargetPath {
    page_path(page).at(Axis::Annotation, mark as u32)
}

fn turned((width, height, rotation): Sheet, degrees: i32) -> Sheet {
    let degrees = degrees.rem_euclid(360) as u16;
    let rotation = (rotation + degrees) % 360;
    if degrees % 180 == 90 {
        (height, width, rotation)
    } else {
        (width, height, rotation)
    }
}

/// How a new mark looks.
struct Look {
    kind: MarkKind,
    color: [u8; 3],
    /// For boxes and lines.
    width: f64,
    opacity: f64,
    fill: Option<[u8; 3]>,
}

impl Look {
    fn of(kind: MarkKind) -> Self {
        let yellow = matches!(kind, MarkKind::Highlight | MarkKind::Note);
        Self {
            kind,
            color: if yellow { YELLOW } else { RED },
            width: 1.5,
            opacity: 1.0,
            fill: None,
        }
    }

    /// A shaded box for a person to decide about. It removes nothing.
    const fn proposal() -> Self {
        Self {
            kind: MarkKind::Rectangle,
            color: RED,
            width: 1.0,
            opacity: 0.35,
            fill: Some(RED),
        }
    }
}

/// Add a mark in this box: left, top, right and bottom on the page as it is shown.
fn add_mark(
    session: &mut EditSession,
    page: usize,
    look: &Look,
    bbox: [f32; 4],
    text: &str,
) -> Reply<()> {
    let document = Arc::clone(session.base_document());
    let info = document
        .page_info(page)
        .map_err(|_| missing("there is no such page"))?;
    let [left, top, right, bottom] = bbox;
    let inside = [
        (left, info.width),
        (right, info.width),
        (top, info.height),
        (bottom, info.height),
    ]
    .into_iter()
    .all(|(at, end)| at.is_finite() && (-1.0..=end + 1.0).contains(&at));
    if !inside {
        return Err(invalid("the place is outside the page"));
    }
    let has_room = match look.kind {
        // A note is a small sign at the left top.
        MarkKind::Note => true,
        MarkKind::Line | MarkKind::Arrow => left != right || top != bottom,
        _ => left < right && top < bottom,
    };
    if !has_room {
        return Err(invalid("the bounding box is left, top, right, bottom"));
    }
    let (w, h) = if look.kind == MarkKind::Note {
        (NOTE_SIZE, NOTE_SIZE)
    } else {
        (right - left, bottom - top)
    };
    let area = Rect {
        x: left,
        y: top,
        w,
        h,
    };
    let mark = NewMark {
        kind: look.kind,
        quads: vec![done(document.display_quad(page, area))?],
        color: look.color,
        text: text.to_owned(),
        author: String::new(),
        date: String::new(),
    };
    let is_drawn = matches!(
        look.kind,
        MarkKind::Rectangle | MarkKind::Oval | MarkKind::Line | MarkKind::Arrow
    );
    if is_drawn {
        let mut points = Vec::with_capacity(2);
        for (x, y) in [(left, top), (right, bottom)] {
            let (x, y) = done(document.display_to_user(page, x, y))?;
            points.push([x, y]);
        }
        let drawing = Drawing {
            points,
            width: look.width,
            opacity: look.opacity,
            fill: look.fill,
        };
        done(session.add_drawing(page, mark, drawing))?;
    } else {
        done(session.add_mark(page, mark))?;
    }
    Ok(())
}

fn mark_kind(name: &str) -> Reply<MarkKind> {
    let known = KINDS.iter().find(|(n, _)| *n == name);
    known.map(|(_, kind)| *kind).ok_or_else(|| {
        invalid(
            "kind is highlight, underline, strikeout, squiggly, note, rectangle, ellipse, line or \
             arrow",
        )
    })
}

pub(super) fn create(seed: &WathaeqSeed) -> Reply<Vec<u8>> {
    let limits = Limits::default();
    let mut sizes = Vec::with_capacity(seed.pages.len());
    for page in &seed.pages {
        let sides = [page.width_pt, page.height_pt];
        if !sides.iter().all(|side| (1.0..=14_400.0).contains(side)) {
            return Err(invalid("the page size is out of range"));
        }
        sizes.push(PageSize::Custom(page.width_pt, page.height_pt));
    }
    let first = sizes.first().copied().unwrap_or(PageSize::A4);
    let bytes = done(blank(1, first, limits))?;
    if sizes.len() < 2 && seed.pages.iter().all(|page| page.annotations.is_empty()) {
        return Ok(bytes);
    }
    let mut session = open(&bytes)?;
    for (at, size) in sizes.iter().enumerate().skip(1) {
        done(session.insert_blank_pages(at, 1, *size))?;
    }
    let bytes = done(session.save_bytes(SaveMode::Compact))?;
    let mut session = open(&bytes)?;
    for (at, page) in seed.pages.iter().enumerate() {
        for mark in &page.annotations {
            let look = Look::of(mark_kind(&mark.kind)?);
            let text = mark.contents.as_deref().unwrap_or_default();
            add_mark(&mut session, at, &look, mark.bbox, text)?;
        }
    }
    let pages = sheets(&session);
    if pages.len() != sizes.len() {
        return Err(not_kept());
    }
    save(&session, &pages)
}

fn text_of(session: &EditSession, page: usize) -> String {
    let text = session.base_document().page_text(page);
    text.map(|text| text.text.trim().to_owned())
        .unwrap_or_default()
}

fn page_item(session: &EditSession, page: usize, text: &str) -> DocumentItem {
    let mut item = DocumentItem::new(page_path(page), "page", text);
    let info = session.base_document().pages().get(page);
    item.size = info.map(|info| (info.width, info.height));
    item
}

pub(super) fn outline(bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
    let session = open(bytes)?;
    let pages = 0..session.page_count();
    Ok(pages
        .map(|page| {
            let text = text_of(&session, page);
            let first = text.lines().find(|line| !line.trim().is_empty());
            let first = shorten(first.unwrap_or_default().trim(), OUTLINE_CHARS);
            page_item(&session, page, &first)
        })
        .collect())
}

/// Left, top, width and height of a mark on the page as it is shown.
fn mark_bounds(document: &Document, page: usize, mark: &Mark) -> Option<[f32; 4]> {
    let mut found: Option<[f32; 4]> = None;
    for quad in &mark.quads {
        let area = document.quad_display(page, quad).ok()?;
        let [left, top, right, bottom] = [area.x, area.y, area.x + area.w, area.y + area.h];
        found = Some(match found {
            Some([l, t, r, b]) => [l.min(left), t.min(top), r.max(right), b.max(bottom)],
            None => [left, top, right, bottom],
        });
    }
    found.map(|[left, top, right, bottom]| [left, top, right - left, bottom - top])
}

pub(super) fn read(bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
    let PartRange::Page { page_index } = part else {
        return Err(invalid("read one page of this PDF"));
    };
    let session = open(bytes)?;
    let page = *page_index as usize;
    if page >= session.page_count() {
        return Ok(Vec::new());
    }
    let mut items = vec![page_item(&session, page, &text_of(&session, page))];
    for (place, mark) in marks_on(&session, page)?.iter().enumerate() {
        let mut item = DocumentItem::new(mark_path(page, place), "annotation", mark.text.as_str());
        item.id = Some(place as u64);
        item.bounds = mark_bounds(session.base_document(), page, mark);
        items.push(item);
    }
    Ok(items)
}

pub(super) fn search(bytes: &[u8], hits: &mut Hits) -> Reply<()> {
    let session = open(bytes)?;
    let marks = marks(&session)?;
    for page in 0..session.page_count() {
        if hits.full() {
            break;
        }
        hits.look_in(&page_path(page), &text_of(&session, page));
        let own = marks.iter().filter(|mark| mark.page == page);
        for (place, mark) in own.enumerate() {
            hits.look_in(&mark_path(page, place), &mark.text);
        }
    }
    Ok(())
}

pub(super) fn locate(bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
    let CommentTarget::Region { page_index, .. } = target else {
        return Err(invalid("comment on an area of a page in this PDF"));
    };
    let page = *page_index as usize;
    if page < open(bytes)?.page_count() {
        Ok(page_path(page))
    } else {
        Err(missing("there is no such page"))
    }
}

pub(super) fn change(bytes: &[u8], edit: &WathaeqMutation) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let mut pages = sheets(&session);
    let changes = match edit {
        WathaeqMutation::RotatePage {
            page_index,
            degrees_cw,
        } => {
            let page = *page_index as usize;
            if page >= pages.len() {
                return Err(missing("there is no such page"));
            }
            if degrees_cw % 90 != 0 {
                return Err(invalid("a page turns by 90, 180 or 270 degrees"));
            }
            let degrees = degrees_cw.rem_euclid(360);
            if degrees == 0 {
                Vec::new()
            } else {
                done(session.rotate_pages(&[page], degrees))?;
                pages[page] = turned(pages[page], degrees);
                let target = page_path(page).at(Axis::Size, 0);
                let change = UnitChange::new(target, ChangeEffect::Changed);
                vec![change.with_before(encode(&Before::Turn(360 - degrees))?)]
            }
        }
        WathaeqMutation::ReorderPages { new_order } => {
            let mut back = vec![usize::MAX; pages.len()];
            for (at, from) in new_order.iter().enumerate() {
                match back.get_mut(*from as usize) {
                    Some(place) if *place == usize::MAX => *place = at,
                    _ => return Err(invalid("new_order names every page once")),
                }
            }
            if new_order.len() != pages.len() {
                return Err(invalid("new_order names every page once"));
            }
            let order: Vec<usize> = new_order.iter().map(|page| *page as usize).collect();
            match (0..order.len()).find(|at| order[*at] != *at) {
                None => Vec::new(),
                Some(first) => {
                    done(session.reorder_pages(&order))?;
                    pages = order.iter().map(|page| pages[*page]).collect();
                    let mut change = UnitChange::new(page_path(first), ChangeEffect::Reordered);
                    let shift = Shift::order(TargetPath::ROOT, Axis::Page, new_order.clone());
                    change.shifts.push(shift);
                    vec![change.with_before(encode(&Before::Order(back))?)]
                }
            }
        }
        WathaeqMutation::AddMarkupAnnotation {
            page_index,
            kind,
            bbox,
            contents,
        } => {
            let look = Look::of(mark_kind(kind)?);
            let text = contents.as_deref().unwrap_or_default();
            vec![new_mark(&mut session, *page_index, &look, *bbox, text)?]
        }
        WathaeqMutation::ProposeRedactionMark {
            page_index,
            bbox,
            overlay_label,
        } => {
            let label = overlay_label.as_deref().map(str::trim);
            let text = label.filter(|label| !label.is_empty()).unwrap_or(PROPOSAL);
            let look = Look::proposal();
            vec![new_mark(&mut session, *page_index, &look, *bbox, text)?]
        }
    };
    Ok(EngineEdit {
        bytes: save(&session, &pages)?,
        changes,
        before_style: None,
    })
}

fn new_mark(
    session: &mut EditSession,
    page: u32,
    look: &Look,
    bbox: [f32; 4],
    text: &str,
) -> Reply<UnitChange> {
    let page = page as usize;
    let place = marks_on(session, page)?.len();
    add_mark(session, page, look, bbox, text)?;
    Ok(UnitChange::new(mark_path(page, place), ChangeEffect::Created).moving(1))
}

fn mark_at(session: &EditSession, page: usize, place: usize) -> Option<Mark> {
    marks_on(session, page).ok()?.into_iter().nth(place)
}

pub(super) fn style(bytes: &[u8], patch: &WathaeqStylePatch) -> Reply<EngineEdit> {
    let mut session = open_to_edit(bytes)?;
    let WathaeqStyleTarget::Annotation {
        page_index,
        annotation_id,
    } = &patch.target;
    let page = *page_index as usize;
    let place = usize::try_from(*annotation_id).unwrap_or(usize::MAX);
    let mark = mark_at(&session, page, place)
        .ok_or_else(|| missing("there is no such annotation on this page"))?;
    let other = [patch.opacity, patch.border_width_pt];
    let color = match &patch.color_hex {
        Some(color) if patch.fill_color_hex.is_none() && other == [None, None] => color,
        _ => {
            return Err(unsupported(
                "only color_hex of an annotation can be changed",
            ))
        }
    };
    let color = parse_hex_color(color).ok_or_else(|| invalid("colours are #RRGGBB"))?;
    if !mark.can_recolor {
        return Err(locked("the colour of this annotation can't be changed"));
    }
    let mut changes = Vec::new();
    if done(session.edit_mark(mark.id, Some(color), None, ""))? {
        let change = UnitChange::new(mark_path(page, place), ChangeEffect::Changed);
        changes.push(match mark.color {
            Some(old) => change.with_before(encode(&Before::Color(old))?),
            None => change,
        });
    }
    let mut old = WathaeqStylePatch::new(patch.target.clone());
    old.color_hex = mark.color.map(hex_color);
    let pages = sheets(&session);
    Ok(EngineEdit {
        bytes: save(&session, &pages)?,
        changes,
        before_style: Some(StylePatch::Wathaeq(old)),
    })
}

pub(super) fn revert(bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    let mut bytes = bytes.to_vec();
    // Marks and page moves have places of their own in the engine, so each step is saved.
    for step in steps {
        let mut session = open_to_edit(&bytes)?;
        let mut pages = sheets(&session);
        let page = step.target.index(Axis::Page).ok_or_else(lost)? as usize;
        let mark = step.target.index(Axis::Annotation);
        let mark = mark.and_then(|place| mark_at(&session, page, place as usize));
        if step.effect == ChangeEffect::Created {
            done(session.delete_mark(mark.ok_or_else(lost)?.id))?;
        } else {
            match decode::<Before>(step)? {
                Before::Turn(degrees) => {
                    done(session.rotate_pages(&[page], degrees))?;
                    let sheet = pages.get_mut(page).ok_or_else(lost)?;
                    *sheet = turned(*sheet, degrees);
                }
                Before::Order(order) => {
                    done(session.reorder_pages(&order))?;
                    pages = order.iter().map(|page| pages[*page]).collect();
                }
                Before::Color(color) => {
                    let id = mark.ok_or_else(lost)?.id;
                    done(session.edit_mark(id, Some(color), None, ""))?;
                }
            }
        }
        bytes = save(&session, &pages)?;
    }
    Ok(bytes)
}

pub(super) fn units(bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    let session = open(bytes)?;
    let marks = marks(&session)?;
    let mut units = Vec::new();
    for (page, sheet) in sheets(&session).into_iter().enumerate() {
        let path = page_path(page);
        let mut inner = vec![unit(path.at(Axis::Size, 0), &format!("{sheet:?}"))];
        let own = marks.iter().filter(|mark| mark.page == page);
        for (place, mark) in own.enumerate() {
            let corner = |at: &f64| (at * 10.0).round() as i64;
            let quads: Vec<i64> = mark.quads.iter().flatten().map(corner).collect();
            let look = format!(
                "{:?}|{quads:?}|{:?}|{}|{}|{:?}|{}|{}",
                mark.kind,
                mark.color,
                mark.text,
                mark.author,
                mark.state,
                mark.state_by,
                mark.answers.is_some(),
            );
            inner.push(unit(mark_path(page, place), &look));
        }
        let mut whole = text_of(&session, page);
        for part in &inner {
            let _ = write!(whole, "\u{1}{}", part.digest);
        }
        units.push(unit(path, &whole));
        units.append(&mut inner);
    }
    Ok(units)
}
