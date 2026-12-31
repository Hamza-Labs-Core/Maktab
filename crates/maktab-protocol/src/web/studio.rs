//! Bounded wire types for the side panels of the five local editors: mail merge,
//! PivotTables, slide masters, diagram layers and lanes, and PDF forms.
//!
//! They travel inside the [`super::frame::Envelope`] as one command, one request and one
//! reply (tag `41` each). What a document says is only ever in the reply to its own page.
//! It is never logged, and a recipient list is never part of a journaled command.

use super::frame::{Attachment, Reader, Writer, MAX_COMMAND_TEXT_BYTES};
use super::pdf::{PageSlotId, PdfOpKind, SlotRect, MAX_PDF_EDIT_SLOTS};
use super::sheet::{CellRef, CivilDate, ColId, RowId, SheetId};
use super::{WebEngine, WebErrorCode};
use alloc::string::String;
use alloc::vec::Vec;

/// Longest name, label or heading a panel shows or sends.
pub const MAX_STUDIO_NAME_BYTES: usize = 256;
/// Most text one form field takes.
pub const MAX_FIELD_TEXT_BYTES: usize = 4096;
/// Most rows one panel lists.
pub const MAX_STUDIO_ITEMS: usize = 512;
/// Most choices of one form field, or values of one heading.
pub const MAX_STUDIO_CHOICES: usize = 64;
/// Most headings of a PivotTable, and most columns of a recipient list that are shown.
pub const MAX_STUDIO_COLUMNS: usize = 256;
/// Most fields of one part of a PivotTable.
pub const MAX_PIVOT_FIELDS: usize = 16;
/// Largest recipient list.
pub const MAX_RECIPIENT_BYTES: u32 = 4 * 1024 * 1024;
/// Most letters one merge writes.
pub const MAX_MERGE_LETTERS: u32 = 1000;
/// A second PDF crosses in parts of at most this size.
pub const MAX_IMPORT_CHUNK_BYTES: usize = 176 * 1024;
/// Largest PDF that can be added to the open one.
pub const MAX_IMPORT_BYTES: usize = 6 * 1024 * 1024;
/// Most areas of one redaction, on all pages together.
pub const MAX_REDACT_AREAS: usize = 2048;
/// Largest coordinate or size in slide or diagram pixels.
pub const MAX_STUDIO_PX: i32 = 20_000;
/// Text of one reply. Longer lists are cut, and say so.
pub const MAX_STUDIO_TEXT_BYTES: usize = 160 * 1024;

type Result<T> = core::result::Result<T, WebErrorCode>;

fn list<T>(w: &mut Writer, items: &[T], each: impl Fn(&mut Writer, &T)) {
    w.u16(items.len().min(usize::from(u16::MAX)) as u16);
    for item in items.iter().take(usize::from(u16::MAX)) {
        each(w, item);
    }
}

fn read_list<'a, T>(
    r: &mut Reader<'a>,
    most: usize,
    each: impl Fn(&mut Reader<'a>) -> Result<T>,
) -> Result<Vec<T>> {
    let count = usize::from(r.u16()?);
    if count > most {
        return Err(WebErrorCode::Limit);
    }
    // Every entry is at least one byte, so a short header cannot reserve a long list.
    let mut items = Vec::with_capacity(count.min(r.remaining()));
    for _ in 0..count {
        items.push(each(r)?);
    }
    Ok(items)
}

fn name(r: &mut Reader<'_>) -> Result<String> {
    r.string(MAX_STUDIO_NAME_BYTES)
}

fn put_opt<T>(w: &mut Writer, value: Option<T>, each: impl Fn(&mut Writer, T)) {
    w.bool(value.is_some());
    if let Some(value) = value {
        each(w, value);
    }
}

fn get_opt<'a, T>(
    r: &mut Reader<'a>,
    each: impl Fn(&mut Reader<'a>) -> Result<T>,
) -> Result<Option<T>> {
    if r.bool()? {
        each(r).map(Some)
    } else {
        Ok(None)
    }
}

fn read_tag<T>(r: &mut Reader<'_>, of: impl Fn(u8) -> Option<T>) -> Result<T> {
    of(r.u8()?).ok_or(WebErrorCode::BadFrame)
}

/// An enum of plain names with one tag each, from 1.
macro_rules! tags {
    ($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $tag:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum $name {
            $($(#[$inner])* $variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn tag(self) -> u8 {
                match self {
                    $(Self::$variant => $tag),+
                }
            }

            pub const fn from_tag(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

tags!(
    /// How a PivotTable sums up a field.
    Summary {
        Sum = 1,
        Count = 2,
        Numbers = 3,
        Average = 4,
        Min = 5,
        Max = 6,
    }
);

tags!(
    /// What stands on a slide master or a layout.
    DesignKind {
        Rectangle = 1,
        Ellipse = 2,
        Rounded = 3,
        Triangle = 4,
        Title = 5,
        Body = 6,
        /// A picture, a footer or another kind that is only moved or removed.
        Other = 7,
    }
);

tags!(
    /// How the shapes of a page are arranged.
    Arrange {
        TopDown = 1,
        LeftToRight = 2,
        RightToLeft = 3,
        Tree = 4,
        Organization = 5,
        Circle = 6,
        Organic = 7,
        MindMap = 8,
        Compact = 9,
    }
);

tags!(
    /// What a form field asks for.
    FieldKind {
        Text = 1,
        CheckBox = 2,
        Radio = 3,
        List = 4,
        Combo = 5,
    }
);

tags!(
    /// Why a form field does not take a value.
    FieldFault {
        ReadOnly = 1,
        Date = 2,
        Number = 3,
        Digits = 4,
        /// The worker has no letters to draw it with.
        Letter = 5,
        TooLong = 6,
    }
);

/// Cells of one sheet, ends included.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GridArea {
    pub sheet: SheetId,
    pub start_row: u32,
    pub start_col: u32,
    pub end_row: u32,
    pub end_col: u32,
}

impl GridArea {
    fn write(&self, w: &mut Writer) {
        w.u32(self.sheet.0);
        for part in [self.start_row, self.start_col, self.end_row, self.end_col] {
            w.u32(part);
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let area = Self {
            sheet: SheetId(r.u32()?),
            start_row: r.u32()?,
            start_col: r.u32()?,
            end_row: r.u32()?,
            end_col: r.u32()?,
        };
        if area.start_row > area.end_row || area.start_col > area.end_col {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(area)
    }
}

fn write_cell(w: &mut Writer, at: CellRef) {
    w.u32(at.sheet.0);
    w.u32(at.row.0);
    w.u32(at.col.0);
}

fn read_cell(r: &mut Reader<'_>) -> Result<CellRef> {
    Ok(CellRef {
        sheet: SheetId(r.u32()?),
        row: RowId(r.u32()?),
        col: ColId(r.u32()?),
    })
}

/// A field that decides which rows count. No kept values means all of them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PivotFilter {
    pub field: u8,
    pub keep: Vec<String>,
}

/// The parts of a PivotTable. Fields are columns of its source, from 0.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PivotLayout {
    pub rows: Vec<u8>,
    pub columns: Vec<u8>,
    pub filters: Vec<PivotFilter>,
    pub values: Vec<(u8, Summary)>,
}

impl PivotLayout {
    /// It counts something, and no field is both a row and a column.
    pub fn is_whole(&self) -> bool {
        !self.values.is_empty() && self.rows.iter().all(|field| !self.columns.contains(field))
    }

    fn heap_bytes(&self) -> usize {
        let kept: usize = self
            .filters
            .iter()
            .flat_map(|filter| &filter.keep)
            .map(|text| text.capacity() + core::mem::size_of::<String>())
            .sum();
        kept + self.rows.capacity() + self.columns.capacity() + 2 * self.values.capacity()
    }

    fn is_within_limits(&self) -> bool {
        self.is_whole()
            && [
                self.rows.len(),
                self.columns.len(),
                self.filters.len(),
                self.values.len(),
            ]
            .iter()
            .all(|count| *count <= MAX_PIVOT_FIELDS)
            && self.filters.iter().all(|filter| {
                filter.keep.len() <= MAX_STUDIO_CHOICES
                    && filter.keep.iter().all(|text| is_name(text))
            })
    }

    fn write(&self, w: &mut Writer) {
        list(w, &self.rows, |w, field| w.u8(*field));
        list(w, &self.columns, |w, field| w.u8(*field));
        list(w, &self.filters, |w, filter| {
            w.u8(filter.field);
            list(w, &filter.keep, |w, text| w.str(text));
        });
        list(w, &self.values, |w, (field, by)| {
            w.u8(*field);
            w.u8(by.tag());
        });
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            rows: read_list(r, MAX_PIVOT_FIELDS, Reader::u8)?,
            columns: read_list(r, MAX_PIVOT_FIELDS, Reader::u8)?,
            filters: read_list(r, MAX_PIVOT_FIELDS, |r| {
                Ok(PivotFilter {
                    field: r.u8()?,
                    keep: read_list(r, MAX_STUDIO_CHOICES, name)?,
                })
            })?,
            values: read_list(r, MAX_PIVOT_FIELDS, |r| {
                Ok((r.u8()?, read_tag(r, Summary::from_tag)?))
            })?,
        })
    }
}

/// One object of a slide master or a layout, in slide pixels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesignShape {
    /// Its number in the file. 0 puts a new one there.
    pub id: u32,
    pub kind: DesignKind,
    pub name: String,
    /// Left, top, width and height.
    pub bounds: [i32; 4],
    /// Its own colour. Without one it has a colour of the theme.
    pub color: Option<[u8; 3]>,
    pub points: u16,
    pub rtl: bool,
}

impl DesignShape {
    fn is_within_limits(&self) -> bool {
        is_name(&self.name)
            && self.bounds.iter().all(|part| is_near(*part))
            && self.bounds[2] > 0
            && self.bounds[3] > 0
            && (1..=400).contains(&self.points)
            && (self.id != 0 || self.kind != DesignKind::Other)
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.id);
        w.u8(self.kind.tag());
        w.str(&self.name);
        for part in self.bounds {
            w.i32(part);
        }
        put_opt(w, self.color, |w, color| w.raw(&color));
        w.u16(self.points);
        w.bool(self.rtl);
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut soft = Soft { r, bad: None };
        let shape = Self::read_softly(&mut soft);
        match soft.bad {
            None => Ok(shape),
            Some(code) => Err(code),
        }
    }

    fn read_softly(r: &mut Soft<'_, '_>) -> Self {
        Self {
            id: r.u32(),
            kind: r.tag(DesignKind::from_tag, DesignKind::Other),
            name: r.name(),
            bounds: [0; 4].map(|_| r.u32() as i32),
            color: r.hard(|r| get_opt(r, Reader::array)),
            points: r.u16(),
            rtl: r.bool(),
        }
    }
}

/// One change made in a side panel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StudioEdit {
    /// A new PivotTable of `source`, with its top corner at `at` on the same sheet.
    PivotCreate {
        source: GridArea,
        at: CellRef,
        layout: PivotLayout,
        rtl: bool,
        /// For formulas that depend on the day, when the edit is done again.
        date: CivilDate,
    },
    /// Another layout for the PivotTable that `at` is in.
    PivotChange {
        at: CellRef,
        layout: PivotLayout,
        rtl: bool,
        date: CivilDate,
    },
    /// Read the source of the PivotTable at `at` again.
    PivotRefresh {
        at: CellRef,
        rtl: bool,
        date: CivilDate,
    },

    /// Give slides one of the layouts of the deck.
    LayoutApply {
        slides: Vec<u64>,
        layout: u16,
        rtl: bool,
    },
    /// Paint the background of a master or a layout.
    DesignBackground {
        design: u16,
        color: [u8; 3],
    },
    /// Give the masters the colours of one of the built-in themes.
    DesignColors {
        theme: u8,
    },
    /// Add an object to a master or a layout, or place and paint one that is there.
    DesignPut {
        design: u16,
        shape: DesignShape,
    },
    DesignRemove {
        design: u16,
        shape: u32,
    },

    LayerAdd {
        page: u32,
        name: String,
    },
    LayerChange {
        page: u32,
        layer: u16,
        name: String,
        hidden: bool,
        locked: bool,
    },
    /// New shapes go on this layer.
    LayerActive {
        page: u32,
        layer: u16,
    },
    /// A pool with lanes, on the active layer. At 0, 0 it goes below everything else.
    PoolInsert {
        page: u32,
        x: i32,
        y: i32,
        title: String,
        lanes: Vec<String>,
        /// The lanes lie one below the other.
        down: bool,
        rtl: bool,
    },
    /// A lane after `part`, which is a lane, or at the end of the pool that it is.
    LaneAdd {
        page: u32,
        part: u64,
        name: String,
    },
    /// How wide a lane is, or how high where they lie one below the other.
    LaneSize {
        page: u32,
        lane: u64,
        size: u32,
    },
    Arrange {
        page: u32,
        by: Arrange,
    },

    /// Type into a text field or a drop-down list.
    FieldText {
        field: u16,
        text: String,
    },
    /// Tick a box or choose a button. `None` leaves none ticked.
    FieldMark {
        field: u16,
        button: Option<u16>,
    },
    /// Choose options of a list.
    FieldItems {
        field: u16,
        items: Vec<u16>,
    },
    FormClear,
    /// Cut the edges off pages, in thousandths of the page: left, top, right, bottom.
    PagesCrop {
        pages: Vec<PageSlotId>,
        edges: [u16; 4],
    },
    /// The next part of a PDF that goes after the last page. The pages are added with
    /// the last part.
    PagesAppend {
        first: bool,
        last: bool,
        bytes: Vec<u8>,
    },
    /// Remove everything in these areas from the file, on all their pages or on none.
    Redact {
        /// The [`FormView::stamp`] of the pages the areas were marked on.
        stamp: u64,
        areas: Vec<(PageSlotId, SlotRect)>,
    },
}

fn is_name(text: &str) -> bool {
    text.len() <= MAX_STUDIO_NAME_BYTES
}

fn is_near(part: i32) -> bool {
    part.unsigned_abs() <= MAX_STUDIO_PX as u32
}

impl StudioEdit {
    pub const fn engine(&self) -> WebEngine {
        match self {
            Self::PivotCreate { .. } | Self::PivotChange { .. } | Self::PivotRefresh { .. } => {
                WebEngine::Jadawel
            }
            Self::LayoutApply { .. }
            | Self::DesignBackground { .. }
            | Self::DesignColors { .. }
            | Self::DesignPut { .. }
            | Self::DesignRemove { .. } => WebEngine::Shara2e7,
            Self::LayerAdd { .. }
            | Self::LayerChange { .. }
            | Self::LayerActive { .. }
            | Self::PoolInsert { .. }
            | Self::LaneAdd { .. }
            | Self::LaneSize { .. }
            | Self::Arrange { .. } => WebEngine::Rosoom,
            Self::FieldText { .. }
            | Self::FieldMark { .. }
            | Self::FieldItems { .. }
            | Self::FormClear
            | Self::PagesCrop { .. }
            | Self::PagesAppend { .. }
            | Self::Redact { .. } => WebEngine::Wathaeq,
        }
    }

    /// Allowlisted name of a slide or diagram change for `scene.commit`.
    pub const fn scene_action(&self) -> &'static str {
        match self {
            Self::LayoutApply { .. } => "apply_layout",
            Self::DesignColors { .. } => "theme",
            Self::LayerAdd { .. } | Self::LayerChange { .. } | Self::LayerActive { .. } => "layer",
            Self::PoolInsert { .. } => "pool",
            Self::LaneAdd { .. } | Self::LaneSize { .. } => "lane",
            Self::Arrange { .. } => "arrange",
            _ => "master",
        }
    }

    /// Allowlisted kind of a PDF change for `pdf.organize`.
    pub const fn pdf_kind(&self) -> PdfOpKind {
        match self {
            Self::PagesCrop { .. } => PdfOpKind::Crop,
            Self::PagesAppend { .. } => PdfOpKind::Merge,
            Self::Redact { .. } => PdfOpKind::Redact,
            _ => PdfOpKind::Fill,
        }
    }

    /// Bytes held outside the value itself.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::PivotCreate { layout, .. } | Self::PivotChange { layout, .. } => {
                layout.heap_bytes()
            }
            Self::LayoutApply { slides, .. } => slides.capacity() * 8,
            Self::DesignPut { shape, .. } => shape.name.capacity(),
            Self::LayerAdd { name, .. }
            | Self::LayerChange { name, .. }
            | Self::LaneAdd { name, .. } => name.capacity(),
            Self::PoolInsert { title, lanes, .. } => {
                title.capacity()
                    + lanes
                        .iter()
                        .map(|lane| lane.capacity() + core::mem::size_of::<String>())
                        .sum::<usize>()
            }
            Self::FieldText { text, .. } => text.capacity(),
            Self::FieldItems { items, .. } => items.capacity() * 2,
            Self::PagesCrop { pages, .. } => pages.capacity() * 16,
            Self::PagesAppend { bytes, .. } => bytes.capacity(),
            Self::Redact { areas, .. } => {
                areas.capacity() * core::mem::size_of::<(PageSlotId, SlotRect)>()
            }
            Self::PivotRefresh { .. }
            | Self::DesignBackground { .. }
            | Self::DesignColors { .. }
            | Self::DesignRemove { .. }
            | Self::LayerActive { .. }
            | Self::LaneSize { .. }
            | Self::Arrange { .. }
            | Self::FieldMark { .. }
            | Self::FormClear => 0,
        }
    }

    /// Whether the worker takes it. The page asks before it sends one, and the worker
    /// before it applies one.
    pub fn is_within_limits(&self) -> bool {
        match self {
            Self::PivotCreate {
                source,
                at,
                layout,
                date,
                ..
            } => source.sheet == at.sheet && layout.is_within_limits() && date.is_valid(),
            Self::PivotChange { layout, date, .. } => layout.is_within_limits() && date.is_valid(),
            Self::PivotRefresh { date, .. } => date.is_valid(),
            Self::LayoutApply { slides, .. } => (1..=MAX_STUDIO_ITEMS).contains(&slides.len()),
            Self::DesignPut { shape, .. } => shape.is_within_limits(),
            Self::LayerAdd { name, .. } => {
                !name.trim().is_empty() && name.len() <= MAX_LAYER_NAME_BYTES
            }
            Self::LayerChange { name, .. } => name.len() <= MAX_LAYER_NAME_BYTES,
            Self::LaneAdd { name, .. } => is_name(name),
            Self::PoolInsert {
                x, y, title, lanes, ..
            } => {
                is_near(*x)
                    && is_near(*y)
                    && is_name(title)
                    && (1..=MAX_NEW_LANES).contains(&lanes.len())
                    && lanes.iter().all(|lane| is_name(lane))
            }
            Self::LaneSize { size, .. } => (MIN_LANE_PX..=MAX_STUDIO_PX as u32).contains(size),
            Self::FieldText { text, .. } => text.len() <= MAX_FIELD_TEXT_BYTES,
            Self::FieldItems { items, .. } => items.len() <= MAX_STUDIO_CHOICES,
            Self::PagesCrop { pages, edges } => {
                (1..=MAX_PDF_EDIT_SLOTS).contains(&pages.len())
                    && edges[0].saturating_add(edges[2]) < 950
                    && edges[1].saturating_add(edges[3]) < 950
                    && edges.iter().any(|edge| *edge > 0)
            }
            Self::PagesAppend { bytes, .. } => (1..=MAX_IMPORT_CHUNK_BYTES).contains(&bytes.len()),
            Self::Redact { areas, .. } => (1..=MAX_REDACT_AREAS).contains(&areas.len()),
            Self::DesignBackground { .. }
            | Self::DesignColors { .. }
            | Self::DesignRemove { .. }
            | Self::LayerActive { .. }
            | Self::Arrange { .. }
            | Self::FieldMark { .. }
            | Self::FormClear => true,
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::PivotCreate {
                source,
                at,
                layout,
                rtl,
                date,
            } => {
                w.u8(1);
                source.write(w);
                write_cell(w, *at);
                layout.write(w);
                w.bool(*rtl);
                date.write(w);
            }
            Self::PivotChange {
                at,
                layout,
                rtl,
                date,
            } => {
                w.u8(2);
                write_cell(w, *at);
                layout.write(w);
                w.bool(*rtl);
                date.write(w);
            }
            Self::PivotRefresh { at, rtl, date } => {
                w.u8(3);
                write_cell(w, *at);
                w.bool(*rtl);
                date.write(w);
            }
            Self::LayoutApply {
                slides,
                layout,
                rtl,
            } => {
                w.u8(10);
                list(w, slides, |w, id| w.u64(*id));
                w.u16(*layout);
                w.bool(*rtl);
            }
            Self::DesignBackground { design, color } => {
                w.u8(11);
                w.u16(*design);
                w.raw(color);
            }
            Self::DesignColors { theme } => {
                w.u8(12);
                w.u8(*theme);
            }
            Self::DesignPut { design, shape } => {
                w.u8(13);
                w.u16(*design);
                shape.write(w);
            }
            Self::DesignRemove { design, shape } => {
                w.u8(14);
                w.u16(*design);
                w.u32(*shape);
            }
            Self::LayerAdd { page, name } => {
                w.u8(20);
                w.u32(*page);
                w.str(name);
            }
            Self::LayerChange {
                page,
                layer,
                name,
                hidden,
                locked,
            } => {
                w.u8(21);
                w.u32(*page);
                w.u16(*layer);
                w.str(name);
                w.bool(*hidden);
                w.bool(*locked);
            }
            Self::LayerActive { page, layer } => {
                w.u8(22);
                w.u32(*page);
                w.u16(*layer);
            }
            Self::PoolInsert {
                page,
                x,
                y,
                title,
                lanes,
                down,
                rtl,
            } => {
                w.u8(23);
                w.u32(*page);
                w.i32(*x);
                w.i32(*y);
                w.str(title);
                list(w, lanes, |w, lane| w.str(lane));
                w.bool(*down);
                w.bool(*rtl);
            }
            Self::LaneAdd { page, part, name } => {
                w.u8(24);
                w.u32(*page);
                w.u64(*part);
                w.str(name);
            }
            Self::LaneSize { page, lane, size } => {
                w.u8(25);
                w.u32(*page);
                w.u64(*lane);
                w.u32(*size);
            }
            Self::Arrange { page, by } => {
                w.u8(26);
                w.u32(*page);
                w.u8(by.tag());
            }
            Self::FieldText { field, text } => {
                w.u8(30);
                w.u16(*field);
                w.str(text);
            }
            Self::FieldMark { field, button } => {
                w.u8(31);
                w.u16(*field);
                put_opt(w, *button, Writer::u16);
            }
            Self::FieldItems { field, items } => {
                w.u8(32);
                w.u16(*field);
                list(w, items, |w, item| w.u16(*item));
            }
            Self::FormClear => w.u8(33),
            Self::PagesCrop { pages, edges } => {
                w.u8(34);
                list(w, pages, |w, page| page.write(w));
                for edge in edges {
                    w.u16(*edge);
                }
            }
            Self::PagesAppend { first, last, bytes } => {
                w.u8(35);
                w.bool(*first);
                w.bool(*last);
                w.u32(bytes.len() as u32);
                w.raw(bytes);
            }
            Self::Redact { stamp, areas } => {
                w.u8(36);
                w.u64(*stamp);
                list(w, areas, |w, (page, area)| {
                    page.write(w);
                    area.write(w);
                });
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let edit = match r.u8()? {
            1 => Self::PivotCreate {
                source: GridArea::read(r)?,
                at: read_cell(r)?,
                layout: PivotLayout::read(r)?,
                rtl: r.bool()?,
                date: CivilDate::read(r)?,
            },
            2 => Self::PivotChange {
                at: read_cell(r)?,
                layout: PivotLayout::read(r)?,
                rtl: r.bool()?,
                date: CivilDate::read(r)?,
            },
            3 => Self::PivotRefresh {
                at: read_cell(r)?,
                rtl: r.bool()?,
                date: CivilDate::read(r)?,
            },
            10 => Self::LayoutApply {
                slides: read_list(r, MAX_STUDIO_ITEMS, Reader::u64)?,
                layout: r.u16()?,
                rtl: r.bool()?,
            },
            11 => Self::DesignBackground {
                design: r.u16()?,
                color: r.array()?,
            },
            12 => Self::DesignColors { theme: r.u8()? },
            13 => Self::DesignPut {
                design: r.u16()?,
                shape: DesignShape::read(r)?,
            },
            14 => Self::DesignRemove {
                design: r.u16()?,
                shape: r.u32()?,
            },
            20 => Self::LayerAdd {
                page: r.u32()?,
                name: name(r)?,
            },
            21 => Self::LayerChange {
                page: r.u32()?,
                layer: r.u16()?,
                name: name(r)?,
                hidden: r.bool()?,
                locked: r.bool()?,
            },
            22 => Self::LayerActive {
                page: r.u32()?,
                layer: r.u16()?,
            },
            23 => Self::PoolInsert {
                page: r.u32()?,
                x: r.i32()?,
                y: r.i32()?,
                title: name(r)?,
                lanes: read_list(r, MAX_NEW_LANES, name)?,
                down: r.bool()?,
                rtl: r.bool()?,
            },
            24 => Self::LaneAdd {
                page: r.u32()?,
                part: r.u64()?,
                name: name(r)?,
            },
            25 => Self::LaneSize {
                page: r.u32()?,
                lane: r.u64()?,
                size: r.u32()?,
            },
            26 => Self::Arrange {
                page: r.u32()?,
                by: read_tag(r, Arrange::from_tag)?,
            },
            30 => Self::FieldText {
                field: r.u16()?,
                text: r.string(MAX_FIELD_TEXT_BYTES)?,
            },
            31 => Self::FieldMark {
                field: r.u16()?,
                button: get_opt(r, Reader::u16)?,
            },
            32 => Self::FieldItems {
                field: r.u16()?,
                items: read_list(r, MAX_STUDIO_CHOICES, Reader::u16)?,
            },
            33 => Self::FormClear,
            34 => Self::PagesCrop {
                pages: read_list(r, MAX_PDF_EDIT_SLOTS, PageSlotId::read)?,
                edges: [r.u16()?, r.u16()?, r.u16()?, r.u16()?],
            },
            35 => Self::PagesAppend {
                first: r.bool()?,
                last: r.bool()?,
                bytes: {
                    let len = r.u32()? as usize;
                    if len > MAX_IMPORT_CHUNK_BYTES {
                        return Err(WebErrorCode::Limit);
                    }
                    r.take(len)?.to_vec()
                },
            },
            36 => Self::Redact {
                stamp: r.u64()?,
                areas: read_list(r, MAX_REDACT_AREAS, |r| {
                    Ok((PageSlotId::read(r)?, SlotRect::read(r)?))
                })?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        };
        if edit.is_within_limits() {
            Ok(edit)
        } else {
            Err(WebErrorCode::BadFrame)
        }
    }
}

/// Longest name of a layer.
pub const MAX_LAYER_NAME_BYTES: usize = 128;
/// Most lanes a pool starts with.
pub const MAX_NEW_LANES: usize = 12;
/// The least size of a lane.
pub const MIN_LANE_PX: u32 = 40;

const _: () = assert!(MAX_IMPORT_CHUNK_BYTES < MAX_COMMAND_TEXT_BYTES);

/// What a side panel wants to know. Nothing here changes the document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StudioAsk {
    /// Merge fields of the letter, and the columns of the list when there is one.
    Merge,
    /// Take the attached recipient list. It is kept until the document is closed.
    Recipients {
        tabs: bool,
        len: u32,
    },
    /// The values of one recipient, from 0.
    Recipient {
        index: u32,
        arabic: bool,
    },
    /// A Word document with one letter for each of these recipients.
    Letters {
        first: u32,
        count: u32,
        arabic: bool,
    },
    /// What a PivotTable of these cells can use, or the one they are in.
    Pivot(GridArea),
    Designs,
    Layers {
        page: u32,
    },
    Form,
    /// Whether a form field takes this text. The answer names the same draft.
    Check {
        field: u16,
        draft: u32,
        text: String,
    },
}

impl StudioAsk {
    pub const fn engine(&self) -> WebEngine {
        match self {
            Self::Merge
            | Self::Recipients { .. }
            | Self::Recipient { .. }
            | Self::Letters { .. } => WebEngine::Nosos,
            Self::Pivot(_) => WebEngine::Jadawel,
            Self::Designs => WebEngine::Shara2e7,
            Self::Layers { .. } => WebEngine::Rosoom,
            Self::Form | Self::Check { .. } => WebEngine::Wathaeq,
        }
    }

    /// What must come with it.
    pub const fn attachment(&self) -> Attachment {
        match self {
            Self::Recipients { len, .. } => Attachment::Bytes(*len),
            _ => Attachment::None,
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Merge => w.u8(1),
            Self::Recipients { tabs, len } => {
                w.u8(2);
                w.bool(*tabs);
                w.u32(*len);
            }
            Self::Recipient { index, arabic } => {
                w.u8(3);
                w.u32(*index);
                w.bool(*arabic);
            }
            Self::Letters {
                first,
                count,
                arabic,
            } => {
                w.u8(4);
                w.u32(*first);
                w.u32(*count);
                w.bool(*arabic);
            }
            Self::Pivot(area) => {
                w.u8(5);
                area.write(w);
            }
            Self::Designs => w.u8(6),
            Self::Layers { page } => {
                w.u8(7);
                w.u32(*page);
            }
            Self::Form => w.u8(8),
            Self::Check { field, draft, text } => {
                w.u8(9);
                w.u16(*field);
                w.u32(*draft);
                w.str(text);
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(match r.u8()? {
            1 => Self::Merge,
            2 => {
                let tabs = r.bool()?;
                let len = r.u32()?;
                if len == 0 || len > MAX_RECIPIENT_BYTES {
                    return Err(WebErrorCode::Limit);
                }
                Self::Recipients { tabs, len }
            }
            3 => Self::Recipient {
                index: r.u32()?,
                arabic: r.bool()?,
            },
            4 => {
                let (first, count, arabic) = (r.u32()?, r.u32()?, r.bool()?);
                if count == 0 || count > MAX_MERGE_LETTERS {
                    return Err(WebErrorCode::Limit);
                }
                Self::Letters {
                    first,
                    count,
                    arabic,
                }
            }
            5 => Self::Pivot(GridArea::read(r)?),
            6 => Self::Designs,
            7 => Self::Layers { page: r.u32()? },
            8 => Self::Form,
            9 => Self::Check {
                field: r.u16()?,
                draft: r.u32()?,
                text: r.string(MAX_FIELD_TEXT_BYTES)?,
            },
            _ => return Err(WebErrorCode::BadFrame),
        })
    }
}

/// One heading of the source of a PivotTable, with the values below it. An empty cell is an
/// empty value.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PivotField {
    pub name: String,
    pub values: Vec<String>,
    /// These are all the values. Of others only some are listed, and to keep a few of those
    /// would leave out rows nobody was asked about.
    pub whole: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PivotView {
    pub source: GridArea,
    pub fields: Vec<PivotField>,
    /// The layout of the PivotTable the cells are in.
    pub layout: Option<PivotLayout>,
    /// Every column has a heading of its own, and there are rows below.
    pub ready: bool,
    /// An empty place for a new one beside the source.
    pub at: CellRef,
}

/// A slide master, or a layout that belongs to the last master before it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesignView {
    pub name: String,
    pub master: bool,
    pub background: Option<[u8; 3]>,
    pub shapes: Vec<DesignShape>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesignsView {
    /// Names of the layouts, in the order [`StudioEdit::LayoutApply`] counts them.
    pub layouts: Vec<String>,
    /// In the order the other edits count them.
    pub designs: Vec<DesignView>,
    /// The first accent colour of the theme.
    pub accent: [u8; 3],
    /// Width and height of a slide in pixels.
    pub size: [u32; 2],
    /// The file has more than is listed.
    pub more: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayerView {
    pub name: String,
    pub hidden: bool,
    pub locked: bool,
    /// Shapes and lines on it.
    pub items: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaneView {
    pub id: u64,
    pub name: String,
    pub size: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolView {
    pub id: u64,
    pub name: String,
    pub down: bool,
    pub lanes: Vec<LaneView>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LayersView {
    pub page: u32,
    pub active: u16,
    pub layers: Vec<LayerView>,
    pub pools: Vec<PoolView>,
    /// The page has more than is listed.
    pub more: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldView {
    pub kind: FieldKind,
    pub label: String,
    pub text: String,
    /// The box that is ticked.
    pub on: Option<u16>,
    pub items: Vec<u16>,
    /// Choices of a list. For boxes and buttons there is one empty text for each.
    pub options: Vec<String>,
    pub required: bool,
    pub read_only: bool,
    pub multiline: bool,
    pub multiple: bool,
    /// The page its first box is on, from 0.
    pub page: Option<u32>,
}

impl FieldView {
    /// Nothing has been entered.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.on.is_none() && self.items.is_empty()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FormView {
    pub fields: Vec<FieldView>,
    /// Required fields that are still empty, in the whole form.
    pub missing: u32,
    /// There are more fields than are listed.
    pub more: bool,
    /// The form can only be filled in with Adobe's own program.
    pub adobe_only: bool,
    /// Stands for the pages and how each is cropped. An area that was marked on others is not
    /// the same area any more.
    pub stamp: u64,
}

/// What a side panel shows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StudioView {
    Merge {
        /// Columns of the recipient list. Empty without one.
        columns: Vec<String>,
        rows: u32,
        /// Merge fields in the letter, each once.
        used: Vec<String>,
    },
    Recipient {
        index: u32,
        values: Vec<String>,
    },
    Pivot(PivotView),
    Designs(DesignsView),
    Layers(LayersView),
    Form(FormView),
    Checked {
        field: u16,
        draft: u32,
        fault: Option<FieldFault>,
    },
}

impl StudioView {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Merge {
                columns,
                rows,
                used,
            } => {
                w.u8(1);
                list(w, columns, |w, text| w.str(text));
                w.u32(*rows);
                list(w, used, |w, text| w.str(text));
            }
            Self::Recipient { index, values } => {
                w.u8(2);
                w.u32(*index);
                list(w, values, |w, text| w.str(text));
            }
            Self::Pivot(view) => {
                w.u8(3);
                view.source.write(w);
                list(w, &view.fields, |w, field| {
                    w.str(&field.name);
                    list(w, &field.values, |w, text| w.str(text));
                    w.bool(field.whole);
                });
                put_opt(w, view.layout.as_ref(), |w, layout| layout.write(w));
                w.bool(view.ready);
                write_cell(w, view.at);
            }
            Self::Designs(view) => {
                w.u8(4);
                list(w, &view.layouts, |w, text| w.str(text));
                list(w, &view.designs, |w, design| {
                    w.str(&design.name);
                    w.bool(design.master);
                    put_opt(w, design.background, |w, color| w.raw(&color));
                    list(w, &design.shapes, |w, shape| shape.write(w));
                });
                w.raw(&view.accent);
                w.u32(view.size[0]);
                w.u32(view.size[1]);
                w.bool(view.more);
            }
            Self::Layers(view) => {
                w.u8(5);
                w.u32(view.page);
                w.u16(view.active);
                list(w, &view.layers, |w, layer| {
                    w.str(&layer.name);
                    w.bool(layer.hidden);
                    w.bool(layer.locked);
                    w.u32(layer.items);
                });
                list(w, &view.pools, |w, pool| {
                    w.u64(pool.id);
                    w.str(&pool.name);
                    w.bool(pool.down);
                    list(w, &pool.lanes, |w, lane| {
                        w.u64(lane.id);
                        w.str(&lane.name);
                        w.u32(lane.size);
                    });
                });
                w.bool(view.more);
            }
            Self::Form(view) => {
                w.u8(6);
                list(w, &view.fields, |w, field| {
                    w.u8(field.kind.tag());
                    w.str(&field.label);
                    w.str(&field.text);
                    put_opt(w, field.on, Writer::u16);
                    list(w, &field.items, |w, item| w.u16(*item));
                    list(w, &field.options, |w, text| w.str(text));
                    for flag in [
                        field.required,
                        field.read_only,
                        field.multiline,
                        field.multiple,
                    ] {
                        w.bool(flag);
                    }
                    put_opt(w, field.page, Writer::u32);
                });
                w.u32(view.missing);
                w.bool(view.more);
                w.bool(view.adobe_only);
                w.u64(view.stamp);
            }
            Self::Checked {
                field,
                draft,
                fault,
            } => {
                w.u8(7);
                w.u16(*field);
                w.u32(*draft);
                w.u8(fault.map_or(0, FieldFault::tag));
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut soft = Soft { r, bad: None };
        let view = Self::read_softly(&mut soft);
        match soft.bad {
            None => Ok(view),
            Some(code) => Err(code),
        }
    }

    fn read_softly(r: &mut Soft<'_, '_>) -> Self {
        match r.u8() {
            1 => Self::Merge {
                columns: r.names(MAX_STUDIO_COLUMNS),
                rows: r.u32(),
                used: r.names(MAX_STUDIO_COLUMNS),
            },
            2 => Self::Recipient {
                index: r.u32(),
                values: r.names(MAX_STUDIO_COLUMNS),
            },
            3 => Self::Pivot(PivotView {
                source: r.hard(GridArea::read),
                fields: r.list(MAX_STUDIO_COLUMNS, |r| PivotField {
                    name: r.name(),
                    values: r.names(MAX_STUDIO_CHOICES),
                    whole: r.bool(),
                }),
                layout: r.hard(|r| get_opt(r, PivotLayout::read)),
                ready: r.bool(),
                at: CellRef {
                    sheet: SheetId(r.u32()),
                    row: RowId(r.u32()),
                    col: ColId(r.u32()),
                },
            }),
            4 => Self::Designs(DesignsView {
                layouts: r.names(MAX_STUDIO_ITEMS),
                designs: r.list(MAX_STUDIO_ITEMS, |r| DesignView {
                    name: r.name(),
                    master: r.bool(),
                    background: r.hard(|r| get_opt(r, Reader::array)),
                    shapes: r.list(MAX_STUDIO_CHOICES, DesignShape::read_softly),
                }),
                accent: r.hard(Reader::array),
                size: [r.u32(), r.u32()],
                more: r.bool(),
            }),
            5 => Self::Layers(LayersView {
                page: r.u32(),
                active: r.u16(),
                layers: r.list(MAX_STUDIO_ITEMS, |r| LayerView {
                    name: r.name(),
                    hidden: r.bool(),
                    locked: r.bool(),
                    items: r.u32(),
                }),
                pools: r.list(MAX_STUDIO_CHOICES, |r| PoolView {
                    id: r.u64(),
                    name: r.name(),
                    down: r.bool(),
                    lanes: r.list(MAX_STUDIO_CHOICES, |r| LaneView {
                        id: r.u64(),
                        name: r.name(),
                        size: r.u32(),
                    }),
                }),
                more: r.bool(),
            }),
            6 => Self::Form(FormView {
                fields: r.list(MAX_STUDIO_ITEMS, |r| FieldView {
                    kind: r.tag(FieldKind::from_tag, FieldKind::Text),
                    label: r.name(),
                    text: r.text(MAX_FIELD_TEXT_BYTES),
                    on: r.hard(|r| get_opt(r, Reader::u16)),
                    items: r.list(MAX_STUDIO_CHOICES, Soft::u16),
                    options: r.names(MAX_STUDIO_CHOICES),
                    required: r.bool(),
                    read_only: r.bool(),
                    multiline: r.bool(),
                    multiple: r.bool(),
                    page: r.hard(|r| get_opt(r, Reader::u32)),
                }),
                missing: r.u32(),
                more: r.bool(),
                adobe_only: r.bool(),
                stamp: r.u64(),
            }),
            7 => Self::Checked {
                field: r.u16(),
                draft: r.u32(),
                fault: match r.u8() {
                    0 => None,
                    tag => {
                        let fault = FieldFault::from_tag(tag);
                        if fault.is_none() {
                            r.fail(WebErrorCode::BadFrame);
                        }
                        fault
                    }
                },
            },
            _ => {
                r.fail(WebErrorCode::BadFrame);
                Self::Form(FormView::default())
            }
        }
    }
}

/// Reads on after a fault with empty values, and keeps the first fault for the end. What a
/// panel shows has very many parts, and going back from each of them is a lot of code for
/// the page that reads it.
struct Soft<'r, 'a> {
    r: &'r mut Reader<'a>,
    bad: Option<WebErrorCode>,
}

impl<'a> Soft<'_, 'a> {
    fn fail(&mut self, code: WebErrorCode) {
        self.bad.get_or_insert(code);
    }

    fn hard<T: Default>(&mut self, read: impl FnOnce(&mut Reader<'a>) -> Result<T>) -> T {
        if self.bad.is_some() {
            return T::default();
        }
        read(self.r).unwrap_or_else(|code| {
            self.bad = Some(code);
            T::default()
        })
    }

    #[inline(never)]
    fn u8(&mut self) -> u8 {
        self.hard(Reader::u8)
    }

    #[inline(never)]
    fn bool(&mut self) -> bool {
        self.hard(Reader::bool)
    }

    #[inline(never)]
    fn u16(&mut self) -> u16 {
        self.hard(Reader::u16)
    }

    #[inline(never)]
    fn u32(&mut self) -> u32 {
        self.hard(Reader::u32)
    }

    #[inline(never)]
    fn u64(&mut self) -> u64 {
        self.hard(Reader::u64)
    }

    #[inline(never)]
    fn text(&mut self, most: usize) -> String {
        self.hard(|r| r.string(most))
    }

    fn name(&mut self) -> String {
        self.text(MAX_STUDIO_NAME_BYTES)
    }

    #[inline(never)]
    fn names(&mut self, most: usize) -> Vec<String> {
        self.list(most, Self::name)
    }

    fn tag<T>(&mut self, of: impl Fn(u8) -> Option<T>, or: T) -> T {
        let tag = self.u8();
        of(tag).unwrap_or_else(|| {
            self.fail(WebErrorCode::BadFrame);
            or
        })
    }

    fn list<T>(&mut self, most: usize, each: impl Fn(&mut Self) -> T) -> Vec<T> {
        let count = usize::from(self.u16());
        if count > most {
            self.fail(WebErrorCode::Limit);
        }
        let mut items = Vec::new();
        while items.len() < count && self.bad.is_none() {
            items.push(each(self));
        }
        items
    }
}

/// The start of `text` that fits in `most` bytes, ending on a character.
pub fn clipped(text: &str, most: usize) -> String {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    String::from(&text[..end])
}
