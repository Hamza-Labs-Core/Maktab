//! Changes that are more than typing: the look of text, filled cells, slides, layers and form
//! fields.
//!
//! A [`StudioCommand`] names every part of a document by its place and never by a number an
//! engine gave it, so the journal can do the same again on the file as it was opened.

use crate::error::MobileError;
use crate::text_window::{EditTarget, MAX_EDIT_UTF16};
use serde::{Deserialize, Serialize};

/// Longest name of a layer, in bytes.
const MAX_NAME: usize = 128;
/// Most entries of a list that are chosen at once.
const MAX_ITEMS: usize = 1_024;
/// Most cells that are filled at once.
const MAX_FILL_CELLS: u64 = 50_000;
/// Farthest place of an object on a slide, in points.
const MAX_PLACE: f32 = 20_000.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

/// `Start` is the side where the paragraph begins to be read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    Start,
    Center,
    End,
    Justify,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum TextList {
    Plain,
    Bulleted,
    Numbered,
}

/// How cells are filled.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum FillWay {
    /// Copy the first row of the area to the others. References move along.
    Down,
    /// Copy the first column to the others.
    Right,
    /// Go on down with what the first `seeds` rows begin.
    SeriesDown { seeds: u32 },
    /// Go on across with what the first `seeds` columns begin.
    SeriesRight { seeds: u32 },
}

/// Cells of one sheet, both corners included.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct CellArea {
    pub sheet: u32,
    pub first_row: u32,
    pub first_col: u32,
    pub last_row: u32,
    pub last_col: u32,
}

impl CellArea {
    fn holds(&self, at: EditTarget) -> bool {
        matches!(at, EditTarget::Cell { sheet, row, col } if sheet == self.sheet
            && (self.first_row..=self.last_row).contains(&row)
            && (self.first_col..=self.last_col).contains(&col))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ArrangeWay {
    TopDown,
    LeftToRight,
    RightToLeft,
    Tree,
    Organization,
    Circle,
    Organic,
    MindMap,
    Compact,
}

/// One change. It is one step of undo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum StudioCommand {
    /// Without a selection the whole paragraph is meant.
    StyleText {
        block: u32,
        start_utf16: u32,
        end_utf16: u32,
        style: TextStyle,
        on: bool,
    },
    /// Level 0 is body text, 1 to 6 are headings.
    SetHeading {
        block: u32,
        level: u8,
    },
    AlignText {
        block: u32,
        align: TextAlign,
    },
    ListText {
        block: u32,
        list: TextList,
    },
    DirectText {
        block: u32,
        rtl: bool,
    },
    FillCells {
        area: CellArea,
        way: FillWay,
    },
    MoveSlide {
        from: u32,
        to: u32,
    },
    /// The copy comes right after the slide.
    DuplicateSlide {
        slide: u32,
    },
    DeleteSlide {
        slide: u32,
    },
    /// Give an object of a slide another place and size, in the units of the slide.
    PlaceObject {
        slide: u32,
        object: u32,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    AddLayer {
        page: u32,
        name: String,
    },
    ChangeLayer {
        page: u32,
        layer: u32,
        name: String,
        hidden: bool,
        locked: bool,
    },
    ArrangeShapes {
        page: u32,
        way: ArrangeWay,
    },
    FillText {
        field: u32,
        text: String,
    },
    /// Turn a box on. `None` turns all boxes of the field off.
    MarkBox {
        field: u32,
        button: Option<u32>,
    },
    ChooseItems {
        field: u32,
        items: Vec<u32>,
    },
    ClearForm,
}

impl StudioCommand {
    /// Refuse what no screen of ours can send, before an engine sees it.
    pub(crate) fn check(&self) -> Result<(), MobileError> {
        let fine = match self {
            Self::StyleText {
                start_utf16,
                end_utf16,
                ..
            } => start_utf16 <= end_utf16,
            Self::SetHeading { level, .. } => *level <= 6,
            Self::FillCells { area, way } => {
                if area.first_row > area.last_row || area.first_col > area.last_col {
                    return Err(MobileError::Unsupported);
                }
                let rows = (area.last_row - area.first_row).saturating_add(1);
                let cols = (area.last_col - area.first_col).saturating_add(1);
                if u64::from(rows) * u64::from(cols) > MAX_FILL_CELLS {
                    return Err(MobileError::BudgetExceeded);
                }
                match way {
                    FillWay::Down => rows > 1,
                    FillWay::Right => cols > 1,
                    FillWay::SeriesDown { seeds } => (1..rows).contains(seeds),
                    FillWay::SeriesRight { seeds } => (1..cols).contains(seeds),
                }
            }
            Self::PlaceObject {
                x,
                y,
                width,
                height,
                ..
            } => {
                [x, y].iter().all(|place| place.abs() <= MAX_PLACE)
                    && [width, height]
                        .iter()
                        .all(|size| (0.0..=MAX_PLACE).contains(*size))
            }
            Self::AddLayer { name, .. } => !name.trim().is_empty() && name.len() <= MAX_NAME,
            Self::ChangeLayer { name, .. } => name.len() <= MAX_NAME,
            Self::FillText { text, .. } => text.encode_utf16().count() <= MAX_EDIT_UTF16,
            Self::ChooseItems { items, .. } => items.len() <= MAX_ITEMS,
            _ => true,
        };
        fine.then_some(()).ok_or(MobileError::Unsupported)
    }

    /// Whether the result depends on the text at `at`.
    pub(crate) fn reads(&self, at: EditTarget) -> bool {
        match self {
            Self::StyleText { block, .. } => at == EditTarget::Paragraph { block: *block },
            Self::FillCells { area, .. } => area.holds(at),
            _ => false,
        }
    }

    /// Whether slides, and the texts on them, have other numbers afterwards.
    pub(crate) const fn moves_slides(&self) -> bool {
        matches!(
            self,
            Self::MoveSlide { .. } | Self::DuplicateSlide { .. } | Self::DeleteSlide { .. }
        )
    }

    /// Where a pen stroke on `surface` is afterwards. `None`: gone with its slide.
    pub(crate) fn carries(&self, surface: u32) -> Option<u32> {
        match *self {
            Self::MoveSlide { from, to } if surface == from => Some(to),
            Self::MoveSlide { from, to } if (from..=to).contains(&surface) => Some(surface - 1),
            Self::MoveSlide { from, to } if (to..=from).contains(&surface) => Some(surface + 1),
            Self::DuplicateSlide { slide } if surface > slide => Some(surface + 1),
            Self::DeleteSlide { slide } if surface == slide => None,
            Self::DeleteSlide { slide } if surface > slide => Some(surface - 1),
            _ => Some(surface),
        }
    }

    /// The way back of [`Self::carries`], for a stroke that is on the slides afterwards.
    pub(crate) fn carries_back(&self, surface: u32) -> u32 {
        match *self {
            Self::MoveSlide { from, to } => Self::MoveSlide { from: to, to: from }
                .carries(surface)
                .unwrap_or(surface),
            // What was drawn on the copy stays, on the slide it was a copy of.
            Self::DuplicateSlide { slide } if surface > slide => surface - 1,
            Self::DeleteSlide { slide } if surface >= slide => surface + 1,
            _ => surface,
        }
    }

    /// For the diagnostics.
    pub(crate) const fn kind(&self) -> &'static str {
        match self {
            Self::StyleText { .. } => "style_text",
            Self::SetHeading { .. } => "set_heading",
            Self::AlignText { .. } => "align_text",
            Self::ListText { .. } => "list_text",
            Self::DirectText { .. } => "direct_text",
            Self::FillCells { .. } => "fill_cells",
            Self::MoveSlide { .. } => "move_slide",
            Self::DuplicateSlide { .. } => "duplicate_slide",
            Self::DeleteSlide { .. } => "delete_slide",
            Self::PlaceObject { .. } => "place_object",
            Self::AddLayer { .. } => "add_layer",
            Self::ChangeLayer { .. } => "change_layer",
            Self::ArrangeShapes { .. } => "arrange_shapes",
            Self::FillText { .. } => "fill_text",
            Self::MarkBox { .. } => "mark_box",
            Self::ChooseItems { .. } => "choose_items",
            Self::ClearForm => "clear_form",
        }
    }
}

/// How a paragraph looks now. A style is on when every letter that was asked about
/// has it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct TextLook {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    /// 0 is body text.
    pub heading: u8,
    pub align: TextAlign,
    pub list: TextList,
    pub rtl: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ObjectKind {
    Shape,
    Table,
    Picture,
    Chart,
    Other,
}

/// An object of a slide, in the units of the slide.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SlideObject {
    /// Its place among the objects of the slide, for [`StudioCommand::PlaceObject`].
    pub object: u32,
    pub kind: ObjectKind,
    /// The beginning of its text, if it has any.
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct LayerInfo {
    /// Empty for the first layer of most files.
    pub name: String,
    pub hidden: bool,
    pub locked: bool,
    /// Shapes and lines on it.
    pub items: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum FieldType {
    Text,
    CheckBox,
    Radio,
    ItemList,
    Combo,
}

/// A field of a form. It is known by its place in the list.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct FormFieldInfo {
    pub kind: FieldType,
    pub label: String,
    pub text: String,
    /// The box that is on.
    pub marked: Option<u32>,
    /// Boxes of a check box or a group of radio buttons.
    pub buttons: u32,
    pub items: Vec<u32>,
    pub options: Vec<String>,
    pub required: bool,
    pub read_only: bool,
    pub multiline: bool,
    pub multiple: bool,
    /// Other text than the options can be typed.
    pub free_text: bool,
    pub page: Option<u32>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, uniffi::Record)]
pub struct FormInfo {
    pub fields: Vec<FormFieldInfo>,
    /// Required fields that are still empty, in the whole form.
    pub missing: u32,
    /// The form has more fields than are listed.
    pub more: bool,
}

/// Why a field does not take a text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum FieldIssue {
    ReadOnly,
    Date,
    Number,
    Digits,
    /// A letter that cannot be drawn with the fonts of the file.
    Letter,
    TooLong,
}

/// What can be taken back and done again.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, uniffi::Record)]
pub struct EditHistory {
    pub can_undo: bool,
    pub can_redo: bool,
}

/// At most `most` bytes of `text`, cut between two characters.
pub(crate) fn clipped(text: &str, most: usize) -> String {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
