//! Slide masters and layouts: what they are made of, and changes to them.

use super::map_shara2e7_err;
use maktab_protocol::web::studio::{
    clipped, DesignKind, DesignShape, DesignView, DesignsView, StudioEdit, MAX_STUDIO_CHOICES,
    MAX_STUDIO_ITEMS, MAX_STUDIO_NAME_BYTES, MAX_STUDIO_PX, MAX_STUDIO_TEXT_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use shara2e7_core::edit::{DeckSession, DesignEdit, DesignObject, MasterDesign};

/// Places of the text colour and of the first accent among the colours of a theme.
const TEXT_COLOR: usize = 1;
const ACCENT_COLOR: usize = 4;

fn kind_of(kind: &str) -> DesignKind {
    match kind {
        "rect" => DesignKind::Rectangle,
        "ellipse" => DesignKind::Ellipse,
        "roundRect" => DesignKind::Rounded,
        "triangle" => DesignKind::Triangle,
        "title" | "ctrTitle" => DesignKind::Title,
        "body" => DesignKind::Body,
        _ => DesignKind::Other,
    }
}

const fn name_of_kind(kind: DesignKind) -> Option<&'static str> {
    Some(match kind {
        DesignKind::Rectangle => "rect",
        DesignKind::Ellipse => "ellipse",
        DesignKind::Rounded => "roundRect",
        DesignKind::Triangle => "triangle",
        DesignKind::Title => "title",
        DesignKind::Body => "body",
        DesignKind::Other => return None,
    })
}

/// Whether text goes in it, so that its colour is the colour of text.
const fn has_text(kind: DesignKind) -> bool {
    matches!(
        kind,
        DesignKind::Title | DesignKind::Body | DesignKind::Other
    )
}

fn to_hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

fn from_hex(text: &str) -> Option<[u8; 3]> {
    if text.len() != 6 || !text.is_ascii() {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(&text[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn theme_color(session: &DeckSession, place: usize) -> [u8; 3] {
    let [r, g, b, _] = session.theme_colors(0)[place];
    [r, g, b]
}

fn short(text: &str) -> String {
    clipped(text, MAX_STUDIO_NAME_BYTES)
}

fn shape_view(object: &DesignObject) -> DesignShape {
    let edge = MAX_STUDIO_PX as f32;
    DesignShape {
        id: object.id,
        kind: kind_of(&object.kind),
        name: short(&object.name),
        bounds: object
            .bounds
            .map(|part| part.clamp(-edge, edge).round() as i32),
        color: from_hex(&object.color),
        points: object.points.clamp(1, 400) as u16,
        rtl: object.rtl,
    }
}

fn design_view(design: &MasterDesign) -> DesignView {
    DesignView {
        name: short(&design.name),
        master: design.master,
        background: from_hex(&design.background),
        shapes: design
            .objects
            .iter()
            .take(MAX_STUDIO_CHOICES)
            .map(shape_view)
            .collect(),
    }
}

/// The layouts a slide can get. A deck that was made here has no file with layouts yet,
/// and gets them from its masters.
fn layout_names(
    session: &DeckSession,
    designs: &[MasterDesign],
) -> Result<Vec<String>, WebErrorCode> {
    let own = session.layout_names().map_err(|e| map_shara2e7_err(&e))?;
    let names = if own.is_empty() {
        designs
            .iter()
            .filter(|design| !design.master)
            .map(|design| design.name.clone())
            .collect()
    } else {
        own
    };
    Ok(names)
}

fn designs_of(session: &DeckSession) -> Result<Vec<MasterDesign>, WebErrorCode> {
    session.designs().map_err(|e| map_shara2e7_err(&e))
}

/// What the layouts and masters panel shows.
pub(super) fn view(session: &DeckSession) -> Result<DesignsView, WebErrorCode> {
    let designs = designs_of(session)?;
    let layouts = layout_names(session, &designs)?;
    // One answer has room for so much. A deck with more says that it has more.
    let mut left = MAX_STUDIO_TEXT_BYTES;
    let mut more = false;
    let mut fits = |bytes: usize| {
        let rest = left.checked_sub(bytes);
        more |= rest.is_none();
        left = rest.unwrap_or(left);
        rest.is_some()
    };
    let names: Vec<String> = layouts
        .iter()
        .take(MAX_STUDIO_ITEMS)
        .map(|name| short(name))
        .take_while(|name| fits(name.len() + 4))
        .collect();
    let mut shown = Vec::new();
    for design in designs.iter().take(MAX_STUDIO_ITEMS) {
        let mut view = design_view(design);
        if !fits(view.name.len() + 16) {
            break;
        }
        // The list goes on without the objects that have no room, so that the others keep
        // their numbers.
        let room = view
            .shapes
            .iter()
            .take_while(|shape| fits(shape.name.len() + 32))
            .count();
        view.shapes.truncate(room);
        shown.push(view);
    }
    more |= names.len() < layouts.len() || shown.len() < designs.len();
    more |= (shown.iter().zip(&designs)).any(|(view, own)| view.shapes.len() < own.objects.len());
    Ok(DesignsView {
        layouts: names,
        designs: shown,
        more,
        accent: theme_color(session, ACCENT_COLOR),
        size: [
            session.width().round() as u32,
            session.height().round() as u32,
        ],
    })
}

fn to_object(
    session: &DeckSession,
    design: &MasterDesign,
    shape: &DesignShape,
) -> Result<DesignObject, WebErrorCode> {
    let old = match shape.id {
        0 => None,
        id => Some(
            design
                .objects
                .iter()
                .find(|object| object.id == id)
                .ok_or(WebErrorCode::Conflict)?,
        ),
    };
    let kind = match old {
        Some(old) => old.kind.clone(),
        None => name_of_kind(shape.kind)
            .ok_or(WebErrorCode::Unsupported)?
            .to_owned(),
    };
    let color = shape
        .color
        .or_else(|| old.and_then(|old| from_hex(&old.color)))
        .unwrap_or_else(|| {
            let place = if has_text(kind_of(&kind)) {
                TEXT_COLOR
            } else {
                ACCENT_COLOR
            };
            theme_color(session, place)
        });
    Ok(DesignObject {
        id: shape.id,
        kind,
        name: shape.name.clone(),
        bounds: shape.bounds.map(|part| part as f32),
        color: to_hex(color),
        points: u32::from(shape.points),
        rtl: shape.rtl,
    })
}

/// Do one change of the panel. It is one step of the undo history, and a refused one
/// leaves the deck as it was.
pub(super) fn apply(
    session: &mut DeckSession,
    edit: &StudioEdit,
) -> Result<Option<u64>, WebErrorCode> {
    let change = |session: &mut DeckSession, design: &MasterDesign, change: DesignEdit| {
        session
            .edit_design(&design.path, change)
            .map(|_| None)
            .map_err(|e| map_shara2e7_err(&e))
    };
    let nth = |session: &DeckSession, index: u16| {
        designs_of(session)?
            .into_iter()
            .nth(usize::from(index))
            .ok_or(WebErrorCode::Conflict)
    };
    match edit {
        StudioEdit::LayoutApply {
            slides,
            layout,
            rtl,
        } => {
            let places = slides
                .iter()
                .map(|id| session.slides().iter().position(|slide| slide.id == *id))
                .collect::<Option<Vec<usize>>>()
                .ok_or(WebErrorCode::Conflict)?;
            let layout = usize::from(*layout);
            let own = session.layout_names().map_err(|e| map_shara2e7_err(&e))?;
            if own.is_empty() {
                // The first slide that gets a layout makes the file that has them. Until
                // then slides are changed one by one, each as a step of its own.
                let designs = designs_of(session)?;
                let design = designs
                    .iter()
                    .filter(|design| !design.master)
                    .nth(layout)
                    .ok_or(WebErrorCode::Conflict)?;
                for (done, place) in places.iter().enumerate() {
                    let step = session.edit_design(&design.path, DesignEdit::Apply(*place));
                    if let Err(error) = step {
                        for _ in 0..done {
                            session.undo();
                        }
                        return Err(map_shara2e7_err(&error));
                    }
                }
            } else {
                session
                    .apply_from_layout(&places, layout, *rtl)
                    .map_err(|e| map_shara2e7_err(&e))?;
            }
            Ok(slides.first().copied())
        }
        StudioEdit::DesignBackground { design, color } => {
            let design = nth(session, *design)?;
            change(session, &design, DesignEdit::Background(to_hex(*color)))
        }
        StudioEdit::DesignColors { theme } => session
            .apply_theme(usize::from(*theme))
            .map(|()| None)
            .map_err(|e| map_shara2e7_err(&e)),
        StudioEdit::DesignPut { design, shape } => {
            let design = nth(session, *design)?;
            let object = to_object(session, &design, shape)?;
            change(session, &design, DesignEdit::Put(object))
        }
        StudioEdit::DesignRemove { design, shape } => {
            let design = nth(session, *design)?;
            if design.objects.iter().all(|object| object.id != *shape) {
                return Err(WebErrorCode::Conflict);
            }
            change(session, &design, DesignEdit::Remove(*shape))
        }
        _ => Err(WebErrorCode::Unsupported),
    }
}
