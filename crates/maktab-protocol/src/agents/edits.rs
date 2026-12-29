//! Typed content for the five apps: seeds for new documents, content edits and style patches.
//!
//! Every index is zero-based and belongs to the revision it was read at. Block, row, column,
//! slide and page ranges include their end; character ranges don't. Characters are Unicode
//! scalar values. Colours are `#RRGGBB`.
use super::{AgentError, AgentErrorCode, MAX_AGENT_TARGETS, MAX_AGENT_TEXT_BYTES};
use crate::AppType;
use alloc::{string::String, vec::Vec};
use core::fmt;
use serde::{Deserialize, Serialize};

/// How one field looks in a tool schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldKind {
    Flag,
    Index,
    Integer,
    Number,
    Text,
    Indexes,
    /// Four numbers: left, top, right, bottom.
    Bounds,
    /// Rows of cell text.
    Rows,
    /// Workbook cell values.
    Cells,
}

/// One field of an edit or a style patch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldSpec {
    pub name: &'static str,
    pub kind: FieldKind,
    pub required: bool,
}

/// One edit and its fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditSpec {
    pub op: &'static str,
    pub fields: &'static [FieldSpec],
}

macro_rules! edits {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($(#[$vmeta:meta])* $variant:ident = $code:literal {
                $($field:ident: $ty:ty = $kind:ident $required:literal),+ $(,)?
            }),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "op", deny_unknown_fields)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $code)] $variant { $($field: $ty),+ },)+
        }

        impl $name {
            pub const SPECS: &'static [EditSpec] = &[$(EditSpec {
                op: $code,
                fields: &[$(FieldSpec {
                    name: stringify!($field),
                    kind: FieldKind::$kind,
                    required: $required,
                }),+],
            }),+];

            pub const fn op(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $code,)+
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self.op())
            }
        }
    };
}

edits! {
    pub enum NososMutation {
        InsertParagraph = "insert_paragraph" {
            index: u32 = Index true,
            text: String = Text true,
            heading_level: Option<u8> = Index false,
            rtl: Option<bool> = Flag false,
        },
        ReplaceParagraphText = "replace_paragraph_text" {
            block_index: u32 = Index true,
            expected_snippet: Option<String> = Text false,
            new_text: String = Text true,
        },
        DeleteParagraph = "delete_paragraph" { block_index: u32 = Index true },
        ReplaceSpan = "replace_span" {
            block_index: u32 = Index true,
            start_char: u32 = Index true,
            end_char: u32 = Index true,
            new_text: String = Text true,
        },
        InsertTable = "insert_table" {
            index: u32 = Index true,
            rows: Vec<Vec<String>> = Rows true,
        },
        SetTableCell = "set_table_cell" {
            table_index: u32 = Index true,
            row: u32 = Index true,
            col: u32 = Index true,
            text: String = Text true,
        },
    }
}

edits! {
    pub enum JadawelMutation {
        SetCells = "set_cells" {
            sheet: String = Text true,
            edits: Vec<CellWrite> = Cells true,
        },
        ClearRange = "clear_range" {
            sheet: String = Text true,
            start_row: u32 = Index true,
            start_col: u32 = Index true,
            end_row: u32 = Index true,
            end_col: u32 = Index true,
        },
        InsertRows = "insert_rows" {
            sheet: String = Text true,
            at_row: u32 = Index true,
            count: u32 = Index true,
        },
        DeleteRows = "delete_rows" {
            sheet: String = Text true,
            at_row: u32 = Index true,
            count: u32 = Index true,
        },
        InsertCols = "insert_cols" {
            sheet: String = Text true,
            at_col: u32 = Index true,
            count: u32 = Index true,
        },
        DeleteCols = "delete_cols" {
            sheet: String = Text true,
            at_col: u32 = Index true,
            count: u32 = Index true,
        },
        AddSheet = "add_sheet" {
            name: String = Text true,
            rtl: bool = Flag true,
        },
        RenameSheet = "rename_sheet" {
            old_name: String = Text true,
            new_name: String = Text true,
        },
    }
}

edits! {
    pub enum Shara2e7Mutation {
        AddSlide = "add_slide" {
            index: Option<u32> = Index false,
            layout: String = Text true,
            title: Option<String> = Text false,
            body: Option<String> = Text false,
            notes: Option<String> = Text false,
        },
        DeleteSlide = "delete_slide" { slide_index: u32 = Index true },
        MoveSlide = "move_slide" {
            from_index: u32 = Index true,
            to_index: u32 = Index true,
        },
        AddShape = "add_shape" {
            slide_index: u32 = Index true,
            kind: String = Text true,
            x_pt: f32 = Number true,
            y_pt: f32 = Number true,
            width_pt: f32 = Number true,
            height_pt: f32 = Number true,
            text: Option<String> = Text false,
        },
        UpdateShapeText = "update_shape_text" {
            slide_index: u32 = Index true,
            shape_id: u64 = Index true,
            text: String = Text true,
        },
        MoveResizeShape = "move_resize_shape" {
            slide_index: u32 = Index true,
            shape_id: u64 = Index true,
            x_pt: f32 = Number true,
            y_pt: f32 = Number true,
            width_pt: f32 = Number true,
            height_pt: f32 = Number true,
        },
        DeleteShape = "delete_shape" {
            slide_index: u32 = Index true,
            shape_id: u64 = Index true,
        },
        SetSpeakerNotes = "set_speaker_notes" {
            slide_index: u32 = Index true,
            notes: String = Text true,
        },
    }
}

edits! {
    pub enum RosoomMutation {
        AddPage = "add_page" { name: String = Text true },
        AddNode = "add_node" {
            page_index: u32 = Index true,
            kind: String = Text true,
            x: f32 = Number true,
            y: f32 = Number true,
            width: f32 = Number true,
            height: f32 = Number true,
            label: String = Text true,
        },
        UpdateNodeLabel = "update_node_label" {
            page_index: u32 = Index true,
            node_id: u64 = Index true,
            label: String = Text true,
        },
        MoveResizeNode = "move_resize_node" {
            page_index: u32 = Index true,
            node_id: u64 = Index true,
            x: f32 = Number true,
            y: f32 = Number true,
            width: f32 = Number true,
            height: f32 = Number true,
        },
        DeleteNode = "delete_node" {
            page_index: u32 = Index true,
            node_id: u64 = Index true,
        },
        ConnectNodes = "connect_nodes" {
            page_index: u32 = Index true,
            from_node: u64 = Index true,
            to_node: u64 = Index true,
            label: Option<String> = Text false,
            route: Option<String> = Text false,
        },
        UpdateEdgeLabel = "update_edge_label" {
            page_index: u32 = Index true,
            edge_id: u64 = Index true,
            label: String = Text true,
        },
        DeleteEdge = "delete_edge" {
            page_index: u32 = Index true,
            edge_id: u64 = Index true,
        },
    }
}

edits! {
    pub enum WathaeqMutation {
        RotatePage = "rotate_page" {
            page_index: u32 = Index true,
            degrees_cw: i32 = Integer true,
        },
        ReorderPages = "reorder_pages" { new_order: Vec<u32> = Indexes true },
        /// `bbox` is left, top, right, bottom in points from the displayed page's top left.
        AddMarkupAnnotation = "add_markup_annotation" {
            page_index: u32 = Index true,
            kind: String = Text true,
            bbox: [f32; 4] = Bounds true,
            contents: Option<String> = Text false,
        },
        /// A visible proposal for a person. The text under it stays in the file.
        ProposeRedactionMark = "propose_redaction_mark" {
            page_index: u32 = Index true,
            bbox: [f32; 4] = Bounds true,
            overlay_label: Option<String> = Text false,
        },
    }
}

/// A typed cell value. A formula may start with `=`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SeedCellValue {
    Empty,
    Text(String),
    Number(f64),
    Bool(bool),
    Formula(String),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellWrite {
    pub row: u32,
    pub col: u32,
    pub value: SeedCellValue,
}

macro_rules! per_engine {
    ($(#[$meta:meta])* pub enum $name:ident {
        $nosos:ident, $jadawel:ident, $shara2e7:ident, $rosoom:ident, $wathaeq:ident
    }) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "engine", rename_all = "lowercase")]
        pub enum $name {
            Nosos($nosos),
            Jadawel($jadawel),
            Shara2e7($shara2e7),
            Rosoom($rosoom),
            Wathaeq($wathaeq),
        }

        impl $name {
            pub const fn app(&self) -> AppType {
                match self {
                    Self::Nosos(_) => AppType::Nosos,
                    Self::Jadawel(_) => AppType::Jadawel,
                    Self::Shara2e7(_) => AppType::Shara2e7,
                    Self::Rosoom(_) => AppType::Rosoom,
                    Self::Wathaeq(_) => AppType::Wathaeq,
                }
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({:?})"), self.app())
            }
        }
    };
}

per_engine! {
    /// One content edit.
    pub enum ContentMutation {
        NososMutation, JadawelMutation, Shara2e7Mutation, RosoomMutation, WathaeqMutation
    }
}

per_engine! {
    /// One formatting change. Only the fields that are present change.
    pub enum StylePatch {
        NososStylePatch, JadawelStylePatch, Shara2e7StylePatch, RosoomStylePatch, WathaeqStylePatch
    }
}

per_engine! {
    /// The first content of a new document.
    pub enum DocumentSeed {
        NososSeed, JadawelSeed, Shara2e7Seed, RosoomSeed, WathaeqSeed
    }
}

const fn text_limit(ok: bool) -> Result<(), AgentError> {
    if ok {
        Ok(())
    } else {
        Err(AgentError::new(AgentErrorCode::TooLarge))
    }
}

impl ContentMutation {
    pub const fn op(&self) -> &'static str {
        match self {
            Self::Nosos(edit) => edit.op(),
            Self::Jadawel(edit) => edit.op(),
            Self::Shara2e7(edit) => edit.op(),
            Self::Rosoom(edit) => edit.op(),
            Self::Wathaeq(edit) => edit.op(),
        }
    }

    /// Limits that hold for every host. Each engine checks positions itself.
    pub fn validate(&self) -> Result<(), AgentError> {
        let (bytes, places) = match self {
            Self::Nosos(edit) => match edit {
                NososMutation::InsertParagraph { text, .. }
                | NososMutation::SetTableCell { text, .. } => (text.len(), 1),
                NososMutation::ReplaceParagraphText {
                    new_text,
                    expected_snippet,
                    ..
                } => (new_text.len() + len(expected_snippet), 1),
                NososMutation::ReplaceSpan { new_text, .. } => (new_text.len(), 1),
                NososMutation::DeleteParagraph { .. } => (0, 1),
                NososMutation::InsertTable { rows, .. } => (
                    rows.iter().flatten().map(String::len).sum(),
                    rows.iter().map(Vec::len).sum(),
                ),
            },
            Self::Jadawel(edit) => match edit {
                JadawelMutation::SetCells { sheet, edits } => (
                    sheet.len()
                        + edits
                            .iter()
                            .map(|edit| match &edit.value {
                                SeedCellValue::Text(text) | SeedCellValue::Formula(text) => {
                                    text.len()
                                }
                                _ => 0,
                            })
                            .sum::<usize>(),
                    edits.len(),
                ),
                JadawelMutation::ClearRange { sheet, .. } => (sheet.len(), 1),
                JadawelMutation::InsertRows { count, .. }
                | JadawelMutation::DeleteRows { count, .. }
                | JadawelMutation::InsertCols { count, .. }
                | JadawelMutation::DeleteCols { count, .. } => (0, *count as usize),
                JadawelMutation::AddSheet { name, .. } => (name.len(), 1),
                JadawelMutation::RenameSheet { old_name, new_name } => {
                    (old_name.len() + new_name.len(), 1)
                }
            },
            Self::Shara2e7(edit) => match edit {
                Shara2e7Mutation::AddSlide {
                    title, body, notes, ..
                } => (len(title) + len(body) + len(notes), 1),
                Shara2e7Mutation::AddShape { text, .. } => (len(text), 1),
                Shara2e7Mutation::UpdateShapeText { text, .. } => (text.len(), 1),
                Shara2e7Mutation::SetSpeakerNotes { notes, .. } => (notes.len(), 1),
                Shara2e7Mutation::DeleteSlide { .. }
                | Shara2e7Mutation::MoveSlide { .. }
                | Shara2e7Mutation::MoveResizeShape { .. }
                | Shara2e7Mutation::DeleteShape { .. } => (0, 1),
            },
            Self::Rosoom(edit) => match edit {
                RosoomMutation::AddPage { name: text }
                | RosoomMutation::AddNode { label: text, .. }
                | RosoomMutation::UpdateNodeLabel { label: text, .. }
                | RosoomMutation::UpdateEdgeLabel { label: text, .. } => (text.len(), 1),
                RosoomMutation::ConnectNodes { label, .. } => (len(label), 1),
                RosoomMutation::MoveResizeNode { .. }
                | RosoomMutation::DeleteNode { .. }
                | RosoomMutation::DeleteEdge { .. } => (0, 1),
            },
            Self::Wathaeq(edit) => match edit {
                WathaeqMutation::ReorderPages { new_order } => (0, new_order.len()),
                WathaeqMutation::AddMarkupAnnotation { contents, .. } => (len(contents), 1),
                WathaeqMutation::ProposeRedactionMark { overlay_label, .. } => {
                    (len(overlay_label), 1)
                }
                WathaeqMutation::RotatePage { .. } => (0, 1),
            },
        };
        if places == 0 {
            return Err(AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the change names no place",
            ));
        }
        text_limit(bytes <= MAX_AGENT_TEXT_BYTES && places <= MAX_AGENT_TARGETS)
    }
}

fn len(text: &Option<String>) -> usize {
    text.as_ref().map_or(0, String::len)
}

macro_rules! targets {
    ($(#[$meta:meta])* pub enum $name:ident {
        $($variant:ident = $code:literal { $($field:ident: $ty:ty = $kind:ident),+ $(,)? }),+ $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "kind", deny_unknown_fields)]
        pub enum $name {
            $(#[serde(rename = $code)] $variant { $($field: $ty),+ },)+
        }

        impl $name {
            pub const SPECS: &'static [EditSpec] = &[$(EditSpec {
                op: $code,
                fields: &[$(FieldSpec {
                    name: stringify!($field),
                    kind: FieldKind::$kind,
                    required: true,
                }),+],
            }),+];
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(match self {
                    $(Self::$variant { .. } => concat!(stringify!($name), "::", stringify!($variant)),)+
                })
            }
        }
    };
}

targets! {
    pub enum NososStyleTarget {
        ParagraphRange = "paragraph_range" { start_block: u32 = Index, end_block: u32 = Index },
        TextSpan = "text_span" {
            block_index: u32 = Index,
            start_char: u32 = Index,
            end_char: u32 = Index,
        },
        TableCells = "table_cells" {
            table_index: u32 = Index,
            start_row: u32 = Index,
            start_col: u32 = Index,
            end_row: u32 = Index,
            end_col: u32 = Index,
        },
    }
}

targets! {
    pub enum JadawelStyleTarget {
        CellRange = "cell_range" {
            sheet: String = Text,
            start_row: u32 = Index,
            start_col: u32 = Index,
            end_row: u32 = Index,
            end_col: u32 = Index,
        },
    }
}

targets! {
    pub enum Shara2e7StyleTarget {
        Slide = "slide" { slide_index: u32 = Index },
        Shape = "shape" { slide_index: u32 = Index, shape_id: u64 = Index },
    }
}

targets! {
    pub enum RosoomStyleTarget {
        Node = "node" { page_index: u32 = Index, node_id: u64 = Index },
        Edge = "edge" { page_index: u32 = Index, edge_id: u64 = Index },
    }
}

targets! {
    pub enum WathaeqStyleTarget {
        Annotation = "annotation" { page_index: u32 = Index, annotation_id: u64 = Index },
    }
}

targets! {
    /// Where a comment goes. PDF bounds are fractions of the displayed page.
    pub enum CommentTarget {
        Text = "text" {
            block_index: u32 = Index,
            start_char: u32 = Index,
            end_char: u32 = Index,
        },
        Cells = "cells" {
            sheet: String = Text,
            start_row: u32 = Index,
            start_col: u32 = Index,
            end_row: u32 = Index,
            end_col: u32 = Index,
        },
        Shape = "shape" { slide_index: u32 = Index, shape_id: u64 = Index },
        Node = "node" { page_index: u32 = Index, node_id: u64 = Index },
        Edge = "edge" { page_index: u32 = Index, edge_id: u64 = Index },
        Region = "region" { page_index: u32 = Index, bbox: [f32; 4] = Bounds },
    }
}

targets! {
    /// One bounded part of a document.
    pub enum PartRange {
        Blocks = "blocks" { start_block: u32 = Index, end_block: u32 = Index },
        Cells = "cells" {
            sheet: String = Text,
            start_row: u32 = Index,
            start_col: u32 = Index,
            end_row: u32 = Index,
            end_col: u32 = Index,
        },
        Slide = "slide" { slide_index: u32 = Index },
        Page = "page" { page_index: u32 = Index },
    }
}

macro_rules! style_patch {
    ($(#[$meta:meta])* pub struct $name:ident for $target:ty {
        $($field:ident: $ty:ty = $kind:ident),+ $(,)?
    }) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub target: $target,
            $(#[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>,)+
        }

        impl $name {
            pub const FIELDS: &'static [FieldSpec] = &[$(FieldSpec {
                name: stringify!($field),
                kind: FieldKind::$kind,
                required: false,
            }),+];

            /// A patch that changes nothing yet.
            pub fn new(target: $target) -> Self {
                Self { target, $($field: None,)+ }
            }

            pub fn is_empty(&self) -> bool {
                [$(self.$field.is_none()),+].iter().all(|none| *none)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).field("target", &self.target).finish()
            }
        }
    };
}

style_patch! {
    pub struct NososStylePatch for NososStyleTarget {
        bold: bool = Flag,
        italic: bool = Flag,
        underline: bool = Flag,
        strikethrough: bool = Flag,
        font_family: String = Text,
        font_size_pt: f32 = Number,
        text_color_hex: String = Text,
        highlight_color_hex: String = Text,
        heading_level: u8 = Index,
        alignment: String = Text,
        direction: String = Text,
        line_spacing: f32 = Number,
        space_before_pt: f32 = Number,
        space_after_pt: f32 = Number,
    }
}

style_patch! {
    pub struct JadawelStylePatch for JadawelStyleTarget {
        number_format: String = Text,
        bold: bool = Flag,
        italic: bool = Flag,
        font_size_pt: f32 = Number,
        text_color_hex: String = Text,
        fill_color_hex: String = Text,
        border_color_hex: String = Text,
        border_style: String = Text,
        horizontal_align: String = Text,
        vertical_align: String = Text,
        wrap_text: bool = Flag,
        direction: String = Text,
        column_width_px: f32 = Number,
        row_height_px: f32 = Number,
    }
}

style_patch! {
    pub struct Shara2e7StylePatch for Shara2e7StyleTarget {
        background_color_hex: String = Text,
        fill_color_hex: String = Text,
        stroke_color_hex: String = Text,
        stroke_width_pt: f32 = Number,
        opacity: f32 = Number,
        bold: bool = Flag,
        italic: bool = Flag,
        font_family: String = Text,
        font_size_pt: f32 = Number,
        text_color_hex: String = Text,
        alignment: String = Text,
        direction: String = Text,
    }
}

style_patch! {
    pub struct RosoomStylePatch for RosoomStyleTarget {
        fill_color_hex: String = Text,
        stroke_color_hex: String = Text,
        stroke_width: f32 = Number,
        rounded: bool = Flag,
        dashed: bool = Flag,
        shadow: bool = Flag,
        opacity: f32 = Number,
        route_kind: String = Text,
        start_arrow: String = Text,
        end_arrow: String = Text,
        font_size_pt: f32 = Number,
        text_color_hex: String = Text,
        bold: bool = Flag,
        italic: bool = Flag,
    }
}

style_patch! {
    pub struct WathaeqStylePatch for WathaeqStyleTarget {
        color_hex: String = Text,
        fill_color_hex: String = Text,
        opacity: f32 = Number,
        border_width_pt: f32 = Number,
    }
}

impl StylePatch {
    /// A patch must change something.
    pub fn validate(&self) -> Result<(), AgentError> {
        let empty = match self {
            Self::Nosos(patch) => patch.is_empty(),
            Self::Jadawel(patch) => patch.is_empty(),
            Self::Shara2e7(patch) => patch.is_empty(),
            Self::Rosoom(patch) => patch.is_empty(),
            Self::Wathaeq(patch) => patch.is_empty(),
        };
        if empty {
            Err(AgentError::hinted(
                AgentErrorCode::InvalidRequest,
                "the style names no field",
            ))
        } else {
            Ok(())
        }
    }
}

/// Text with one look.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedRun {
    pub text: String,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underline: bool,
}

/// List marker of a paragraph.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeedList {
    Bullet,
    Number,
}

/// `runs`, when present, replace `text`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedParagraph {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub heading_level: u8,
    #[serde(default)]
    pub rtl: Option<bool>,
    #[serde(default)]
    pub list: Option<SeedList>,
    #[serde(default)]
    pub runs: Vec<SeedRun>,
}

impl SeedParagraph {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            heading_level: level,
            ..Self::default()
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedTable {
    pub rows: Vec<Vec<String>>,
}

/// Paragraphs first, then the tables.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NososSeed {
    #[serde(default)]
    pub paragraphs: Vec<SeedParagraph>,
    #[serde(default)]
    pub tables: Vec<SeedTable>,
}

/// One sheet with its cells as `[row, column, value]`. Each style must name this sheet.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSheet {
    pub name: String,
    #[serde(default)]
    pub rtl: bool,
    #[serde(default)]
    pub cells: Vec<(u32, u32, SeedCellValue)>,
    #[serde(default)]
    pub styles: Vec<JadawelStylePatch>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JadawelSeed {
    #[serde(default)]
    pub sheets: Vec<SeedSheet>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SlideAspectKind {
    #[default]
    #[serde(rename = "widescreen_16x9")]
    Widescreen16x9,
    #[serde(rename = "standard_4x3")]
    Standard4x3,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedShape {
    pub kind: String,
    pub x_pt: f32,
    pub y_pt: f32,
    pub width_pt: f32,
    pub height_pt: f32,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSlide {
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body_lines: Vec<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub shapes: Vec<SeedShape>,
    #[serde(default)]
    pub background_hex: Option<String>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shara2e7Seed {
    #[serde(default)]
    pub aspect: SlideAspectKind,
    #[serde(default)]
    pub slides: Vec<SeedSlide>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedDiagramNode {
    pub kind: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub label: String,
}

/// `from_node` and `to_node` count this page's nodes from zero.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedDiagramEdge {
    pub from_node: u32,
    pub to_node: u32,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub route: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedDiagramPage {
    pub name: String,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub nodes: Vec<SeedDiagramNode>,
    #[serde(default)]
    pub edges: Vec<SeedDiagramEdge>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosoomSeed {
    #[serde(default)]
    pub pages: Vec<SeedDiagramPage>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedPdfAnnotation {
    pub kind: String,
    pub bbox: [f32; 4],
    #[serde(default)]
    pub contents: Option<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedPdfPage {
    pub width_pt: f32,
    pub height_pt: f32,
    #[serde(default)]
    pub annotations: Vec<SeedPdfAnnotation>,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WathaeqSeed {
    #[serde(default)]
    pub pages: Vec<SeedPdfPage>,
}

impl DocumentSeed {
    /// The file ending of the new document, without a dot.
    pub const fn extension(&self) -> &'static str {
        app_extension(self.app())
    }
}

/// The file ending each app writes.
pub const fn app_extension(app: AppType) -> &'static str {
    match app {
        AppType::Nosos => "docx",
        AppType::Jadawel => "xlsx",
        AppType::Shara2e7 => "pptx",
        AppType::Rosoom => "drawio",
        AppType::Wathaeq => "pdf",
    }
}

/// The lowercase name of an app in requests and logs.
pub const fn app_code(app: AppType) -> &'static str {
    match app {
        AppType::Nosos => "nosos",
        AppType::Jadawel => "jadawel",
        AppType::Shara2e7 => "shara2e7",
        AppType::Rosoom => "rosoom",
        AppType::Wathaeq => "wathaeq",
    }
}

/// Read `#RRGGBB`.
pub fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?.as_bytes();
    if digits.len() != 6 {
        return None;
    }
    let pairs = [
        (digits[0], digits[1]),
        (digits[2], digits[3]),
        (digits[4], digits[5]),
    ];
    let mut color = [0u8; 3];
    for (slot, (first, second)) in color.iter_mut().zip(pairs) {
        let high = char::from(first).to_digit(16)?;
        let low = char::from(second).to_digit(16)?;
        *slot = (high * 16 + low) as u8;
    }
    Some(color)
}

/// Write `#RRGGBB`.
pub fn hex_color(color: [u8; 3]) -> String {
    alloc::format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}
