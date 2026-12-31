//! The side panel of the open document: mail merge, PivotTables, slide layouts, diagram
//! layers and lanes, and PDF forms.
//!
//! This holds what the panel knows and decides what a press or a typed value does. It says
//! what to show as a list of [`Row`]s, so all of it can be tested without a browser. A
//! recipient list and what is typed here are never stored or logged.

use crate::jadawel::{a1_address, normalize_numeric_control, parse_a1_jump};
use crate::locale::LocaleStrings;
use crate::supervisor::StudioTopic;
use maktab_protocol::web::pdf::{PageSlotId, SlotRect};
use maktab_protocol::web::sheet::{CellRef, CivilDate, ColId, RowId};
use maktab_protocol::web::studio::{
    Arrange, DesignKind, DesignShape, DesignsView, FieldFault, FieldKind, FieldView, FormView,
    GridArea, LayersView, PivotFilter, PivotLayout, PivotView, StudioAsk, StudioEdit, StudioView,
    Summary, MAX_FIELD_TEXT_BYTES, MAX_IMPORT_BYTES, MAX_IMPORT_CHUNK_BYTES, MAX_LAYER_NAME_BYTES,
    MAX_MERGE_LETTERS, MAX_NEW_LANES, MAX_PIVOT_FIELDS, MAX_RECIPIENT_BYTES, MAX_REDACT_AREAS,
    MAX_STUDIO_CHOICES, MAX_STUDIO_NAME_BYTES, MAX_STUDIO_PX, MIN_LANE_PX,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use std::collections::BTreeMap;
use std::rc::Rc;

/// The first accent colour of each built-in theme, in the order of
/// [`StudioEdit::DesignColors`].
pub const THEMES: [[u8; 3]; 6] = [
    [0x15, 0x4B, 0xA3],
    [0x33, 0x4B, 0x67],
    [0x11, 0x63, 0x44],
    [0x98, 0x3B, 0x13],
    [0x65, 0x30, 0xA2],
    [0x00, 0x63, 0x78],
];

/// Most lines of a list in the panel before it says that there are more.
const MAX_LISTED: usize = 256;

type Text = fn(&LocaleStrings) -> &String;

/// What a control of the panel is for. Numbers count within the list it stands in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Act {
    Tab(u8),

    PickList,
    Insert(usize),
    FieldName,
    InsertNamed,
    Step(bool),
    LettersFrom,
    LettersTo,
    MakeLetters,

    UseSelection,
    PivotRow(u8),
    PivotColumn(u8),
    PivotFilter(u8),
    PivotValue(u8),
    PivotBy(usize),
    PivotKeep(usize, usize),
    PivotAt,
    MakePivot,
    RefreshPivot,

    EditSlides,
    Layout(usize),
    LayoutOn(bool),
    Design(usize),
    Background,
    Theme(u8),
    AddShape(DesignKind),
    Shape(usize),
    ShapeName,
    ShapeColor,
    ShapeSide(usize),
    RemoveShape,

    Layer(usize),
    HideLayer(usize),
    LockLayer(usize),
    RenameLayer(usize),
    LayerName,
    NewLayer,
    AddLayer,
    PoolTitle,
    PoolLanes,
    PoolDown,
    AddPool,
    Lane(u64),
    LaneSize,
    LaneName,
    AddLane,
    ArrangeBy,
    ArrangeNow,
    SaveVisio,

    Field(u16),
    Choice(u16),
    Mark(u16, u16),
    Item(u16, u16),
    ClearForm,
    Edge(usize),
    AllPages,
    Crop,
    PickPdf,
    Draw,
    MarkFound,
    DropMarks,
    Redact,
}

/// A picture on a button. The button has a name too, which its tooltip shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Icon {
    Add,
    Remove,
    Rename,
    Shown,
    Hidden,
    Locked,
    Unlocked,
    Previous,
    Next,
    Rows,
    Columns,
    Filter,
    Sum,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Button {
    pub act: Act,
    pub label: String,
    pub icon: Option<Icon>,
    /// The one that does what the section is for.
    pub main: bool,
    /// For one that stays pressed.
    pub on: Option<bool>,
    pub off: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    pub label: String,
    pub meta: String,
    pub pick: Option<Act>,
    pub on: bool,
    pub tools: Vec<Button>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Field {
    pub act: Act,
    pub label: String,
    pub value: String,
    pub hint: String,
    pub number: bool,
    pub lines: bool,
    pub must: bool,
    pub off: bool,
    /// Why the value is not taken.
    pub problem: Option<String>,
}

/// One part of the panel, from top to bottom.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Row {
    Tabs(Vec<Button>),
    Head(String),
    Note {
        text: String,
        bad: bool,
    },
    Items(Vec<Item>),
    Field(Field),
    /// Two or four short fields side by side.
    Fields(Vec<Field>),
    Pick {
        act: Act,
        label: String,
        options: Vec<String>,
        at: usize,
        must: bool,
        off: bool,
    },
    Check {
        act: Act,
        label: String,
        on: bool,
        off: bool,
    },
    Color {
        act: Act,
        label: String,
        value: [u8; 3],
    },
    Swatches(Vec<(Act, String, [u8; 3], bool)>),
    Pairs(Vec<(String, String)>),
    Actions(Vec<Button>),
}

/// What the shell does for the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Ask(StudioAsk),
    /// A recipient list for the worker, and whether tabs part its columns.
    List(bool, Rc<[u8]>),
    Edit(Vec<StudioEdit>),
    /// Text to put where the caret is.
    Insert(String),
    PickList,
    PickPdf,
    EditSlides,
    SaveVisio,
}

/// Where the user is in the document.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub arabic: bool,
    pub today: CivilDate,
    pub cells: GridArea,
    /// The diagram page that is shown.
    pub page: u32,
    /// The slide that is shown, and all of them.
    pub slide: Option<u64>,
    pub slides: Vec<u64>,
    /// The PDF page that is shown, and all that are known.
    pub slot: Option<PageSlotId>,
    pub slots: Vec<PageSlotId>,
    /// What the search has found.
    pub found: Vec<(PageSlotId, SlotRect)>,
    /// The document can be changed.
    pub can_edit: bool,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            arabic: false,
            today: CivilDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            cells: GridArea {
                sheet: Default::default(),
                start_row: 0,
                start_col: 0,
                end_row: 0,
                end_col: 0,
            },
            page: 0,
            slide: None,
            slides: Vec::new(),
            slot: None,
            slots: Vec::new(),
            found: Vec::new(),
            can_edit: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Merge {
    columns: Vec<String>,
    rows: u32,
    used: Vec<String>,
    /// The recipient that is shown, from 0.
    index: u32,
    values: Vec<String>,
    name: String,
    /// From and to, counted from 1.
    range: (u32, u32),
}

#[derive(Clone, Debug, Default)]
struct Pivot {
    view: Option<PivotView>,
    asked: Option<GridArea>,
    layout: PivotLayout,
    at: String,
}

#[derive(Clone, Debug, Default)]
struct Deck {
    view: Option<DesignsView>,
    layout: usize,
    all: bool,
    design: usize,
    shape: Option<usize>,
}

#[derive(Clone, Debug, Default)]
struct Layers {
    view: Option<LayersView>,
    renaming: Option<usize>,
    name: String,
    title: String,
    lanes: u32,
    down: bool,
    lane: Option<u64>,
    lane_name: String,
    by: usize,
}

#[derive(Clone, Debug, Default)]
struct Form {
    view: Option<FormView>,
    /// Typed text the document does not have yet, and why it does not take it.
    drafts: BTreeMap<u16, (String, Option<FieldFault>)>,
    edges: [u16; 4],
    all: bool,
    marks: Vec<(PageSlotId, SlotRect)>,
    drawing: bool,
    /// These marks are on their way to the worker.
    sent: bool,
}

#[derive(Clone, Debug, Default)]
pub struct StudioState {
    open: bool,
    engine: Option<WebEngine>,
    tab: u8,
    /// Something is on its way that takes a while.
    busy: bool,
    note: Option<(Text, bool)>,
    merge: Merge,
    pivot: Pivot,
    deck: Deck,
    layers: Layers,
    form: Form,
}

/// What the panel is called for this app. It is the name of its button too.
pub fn title(engine: WebEngine, t: &LocaleStrings) -> &String {
    match engine {
        WebEngine::Nosos => &t.studio_merge,
        WebEngine::Jadawel => &t.studio_pivot,
        WebEngine::Shara2e7 => &t.studio_designs,
        WebEngine::Rosoom => &t.studio_layers,
        WebEngine::Wathaeq => &t.studio_pdf,
    }
}

/// A merge field as it stands in the letter.
pub fn merge_marker(key: &str) -> String {
    format!("\u{27e6}MERGEFIELD {key}\u{27e7}")
}

/// A name a merge field can have.
fn is_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_STUDIO_NAME_BYTES
        && !key
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{27e6}' | '\u{27e7}'))
}

fn number(value: &str) -> Option<u32> {
    normalize_numeric_control(value.trim()).parse().ok()
}

fn signed(value: &str) -> Option<i32> {
    normalize_numeric_control(value.trim()).parse().ok()
}

/// `#rrggbb` as three bytes.
fn color_of(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let bits = u32::from_str_radix(hex, 16).ok()?;
    let [_, r, g, b] = bits.to_be_bytes();
    Some([r, g, b])
}

pub fn hex_of([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// One recipient of a JSON list, with its values in the order they are written.
struct Record(Vec<(String, String)>);

/// A value of a recipient. Lists and objects in it have no place in a letter.
struct Plain(String);

impl<'de> Deserialize<'de> for Plain {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        match serde_json::Value::deserialize(from)? {
            serde_json::Value::Null => Ok(Self(String::new())),
            serde_json::Value::String(text) => Ok(Self(text)),
            serde_json::Value::Bool(value) => Ok(Self(value.to_string())),
            serde_json::Value::Number(value) => Ok(Self(value.to_string())),
            _ => Err(serde::de::Error::custom("not a plain value")),
        }
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Pairs;
        impl<'de> Visitor<'de> for Pairs {
            type Value = Record;

            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Record, A::Error> {
                let mut pairs = Vec::new();
                while let Some((key, Plain(value))) = map.next_entry::<String, Plain>()? {
                    pairs.push((key, value));
                }
                Ok(Record(pairs))
            }
        }
        from.deserialize_map(Pairs)
    }
}

/// A JSON list of recipients as the table the worker reads: the names of the values come
/// first, in the order they are first seen.
pub fn table_of_json(json: &str) -> Result<String, WebErrorCode> {
    let records: Vec<Record> = serde_json::from_str(json.trim_start_matches('\u{feff}'))
        .map_err(|_| WebErrorCode::BadFrame)?;
    let mut keys: Vec<&str> = Vec::new();
    for (key, _) in records.iter().flat_map(|record| &record.0) {
        if !keys.contains(&key.as_str()) {
            // Looking for each name among very many would take too long.
            if keys.len() >= MAX_LISTED {
                return Err(WebErrorCode::Limit);
            }
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Err(WebErrorCode::BadFrame);
    }
    fn put<'a>(out: &mut String, cells: impl Iterator<Item = &'a str>) {
        for (index, cell) in cells.enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&cell.replace('"', "\"\""));
            out.push('"');
        }
        out.push('\n');
    }
    let mut out = String::new();
    put(&mut out, keys.iter().copied());
    for record in &records {
        put(
            &mut out,
            keys.iter().map(|key| {
                let value = record.0.iter().find(|(name, _)| name == key);
                value.map_or("", |(_, value)| value.as_str())
            }),
        );
        if out.len() > MAX_RECIPIENT_BYTES as usize {
            return Err(WebErrorCode::Limit);
        }
    }
    Ok(out)
}

/// A page rectangle as it is seen, from 0 to 1, on the page before it is turned.
pub fn unturned([x0, y0, x1, y1]: [f64; 4], turned: u16) -> SlotRect {
    let (left, right) = (x0.min(x1), x0.max(x1));
    let (top, bottom) = (y0.min(y1), y0.max(y1));
    let (a, b, c, d) = match turned % 360 {
        90 => (top, 1.0 - right, bottom, 1.0 - left),
        180 => (1.0 - right, 1.0 - bottom, 1.0 - left, 1.0 - top),
        270 => (1.0 - bottom, left, 1.0 - top, right),
        _ => (left, top, right, bottom),
    };
    SlotRect::from_unit_f64(a, b, c, d)
}

fn button(act: Act, label: &str) -> Button {
    Button {
        act,
        label: label.to_owned(),
        icon: None,
        main: false,
        on: None,
        off: false,
    }
}

fn tool(act: Act, icon: Icon, label: &str) -> Button {
    Button {
        icon: Some(icon),
        ..button(act, label)
    }
}

fn field(act: Act, label: &str, value: impl Into<String>) -> Field {
    Field {
        act,
        label: label.to_owned(),
        value: value.into(),
        hint: String::new(),
        number: false,
        lines: false,
        must: false,
        off: false,
        problem: None,
    }
}

fn number_field(act: Act, label: &str, value: impl ToString) -> Field {
    Field {
        number: true,
        ..field(act, label, value.to_string())
    }
}

fn head(text: &str) -> Row {
    Row::Head(text.to_owned())
}

fn say(text: impl Into<String>) -> Row {
    Row::Note {
        text: text.into(),
        bad: false,
    }
}

impl StudioState {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// What went wrong last, to be said once.
    pub fn problem(&self, t: &LocaleStrings) -> Option<String> {
        let (text, bad) = self.note.filter(|_| self.open)?;
        bad.then(|| text(t).clone())
    }

    /// The user marks areas of the page now.
    pub fn is_drawing(&self) -> bool {
        self.open && self.form.drawing
    }

    pub fn marks(&self) -> &[(PageSlotId, SlotRect)] {
        if self.open {
            &self.form.marks
        } else {
            &[]
        }
    }

    /// Another document is open.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.form.drawing = false;
        self.note = None;
    }

    pub fn show(&mut self, engine: WebEngine, place: &Place) -> Vec<Effect> {
        if self.engine != Some(engine) {
            self.reset();
            self.engine = Some(engine);
            self.layers.lanes = 3;
        }
        self.open = true;
        self.refresh(place)
    }

    /// The document changed, or another part of it is shown: what the panel says of it is
    /// asked for again.
    pub fn refresh(&mut self, place: &Place) -> Vec<Effect> {
        let Some(engine) = self.engine.filter(|_| self.open) else {
            return Vec::new();
        };
        let ask = match engine {
            WebEngine::Nosos => StudioAsk::Merge,
            WebEngine::Jadawel => {
                // The cells stay the ones that were chosen while a layout is put together.
                let cells = *self.pivot.asked.get_or_insert(place.cells);
                StudioAsk::Pivot(cells)
            }
            WebEngine::Shara2e7 if !place.can_edit => return Vec::new(),
            WebEngine::Shara2e7 => StudioAsk::Designs,
            WebEngine::Rosoom => StudioAsk::Layers { page: place.page },
            WebEngine::Wathaeq => StudioAsk::Form,
        };
        vec![Effect::Ask(ask)]
    }

    /// The document moved on, so what was asked for is done.
    pub fn changed(&mut self, place: &Place) -> Vec<Effect> {
        self.busy = false;
        if self.form.sent {
            self.form.sent = false;
            self.form.marks.clear();
        }
        self.refresh(place)
    }

    fn edit(&mut self, edits: Vec<StudioEdit>) -> Vec<Effect> {
        self.note = None;
        if edits.iter().all(StudioEdit::is_within_limits) {
            self.busy = true;
            vec![Effect::Edit(edits)]
        } else {
            self.tell(|t| &t.studio_too_much)
        }
    }

    fn tell(&mut self, text: Text) -> Vec<Effect> {
        self.note = Some((text, true));
        Vec::new()
    }

    /// The worker was asked for something and cannot do it.
    pub fn failed(&mut self, topic: StudioTopic, code: WebErrorCode) {
        self.busy = false;
        match (topic, code) {
            (StudioTopic::Recipients, WebErrorCode::Limit) => {
                self.tell(|t| &t.studio_list_large);
            }
            (StudioTopic::Recipients, _) => {
                self.tell(|t| &t.studio_list_unread);
            }
            (StudioTopic::Letters, WebErrorCode::Conflict) => {
                self.tell(|t| &t.studio_letters_unknown);
            }
            (StudioTopic::Letters, _) => {
                self.tell(|t| &t.studio_letters_failed);
            }
            (StudioTopic::Check(index), _) => {
                self.form.drafts.remove(&index);
                self.tell(|t| &t.studio_refused);
            }
            // The next change asks again, and what is shown stays.
            _ => {}
        }
    }

    /// The document stayed as it was, because the change was refused.
    pub fn refused(&mut self, code: WebErrorCode) {
        self.busy = false;
        self.form.sent = false;
        let pdf = self.engine == Some(WebEngine::Wathaeq);
        let sheet = self.engine == Some(WebEngine::Jadawel);
        if let Some(view) = self.pivot.view.as_ref().filter(|v| v.layout.is_none()) {
            // There is no new PivotTable to go on with.
            self.pivot.asked = Some(view.source);
        }
        self.tell(match code {
            WebErrorCode::UnsafeExport if pdf => |t| &t.studio_redact_unsure,
            WebErrorCode::Permission => |t| &t.studio_locked,
            WebErrorCode::Limit => |t| &t.studio_too_much,
            WebErrorCode::Conflict if sheet => |t| &t.studio_pivot_place,
            _ => |t| &t.studio_refused,
        });
    }

    pub fn unchanged(&mut self) {
        self.busy = false;
        self.form.sent = false;
    }

    /// The letters are written and offered as a file.
    pub fn letters_done(&mut self) {
        self.busy = false;
        self.note = None;
    }

    pub fn answered(&mut self, topic: StudioTopic, view: StudioView, place: &Place) -> Vec<Effect> {
        match view {
            StudioView::Merge {
                columns,
                rows,
                used,
            } => {
                let is_new = topic == StudioTopic::Recipients;
                let merge = &mut self.merge;
                if is_new || merge.columns != columns || merge.rows != rows {
                    merge.index = merge.index.min(rows.saturating_sub(1));
                    merge.values.clear();
                    merge.range = (1, rows.min(MAX_MERGE_LETTERS));
                }
                (merge.columns, merge.rows, merge.used) = (columns, rows, used);
                if is_new {
                    self.busy = false;
                    self.note = None;
                }
                if self.merge.rows > 0 && self.merge.values.is_empty() {
                    return self.recipient(self.merge.index, place);
                }
            }
            StudioView::Recipient { index, values } => {
                if index == self.merge.index {
                    self.merge.values = values;
                }
            }
            StudioView::Pivot(view) => {
                let pivot = &mut self.pivot;
                let other = pivot.view.as_ref().is_none_or(|old| {
                    old.source != view.source
                        || old.fields.len() != view.fields.len()
                        || old.layout != view.layout
                });
                if other {
                    pivot.layout = view.layout.clone().unwrap_or_default();
                    pivot.at = a1_address(view.at.row.0, view.at.col.0);
                }
                pivot.view = Some(view);
            }
            StudioView::Designs(view) => {
                let deck = &mut self.deck;
                deck.layout = deck.layout.min(view.layouts.len().saturating_sub(1));
                deck.design = deck.design.min(view.designs.len().saturating_sub(1));
                let shapes = view.designs.get(deck.design).map_or(0, |d| d.shapes.len());
                deck.shape = deck.shape.filter(|shape| *shape < shapes);
                deck.view = Some(view);
            }
            StudioView::Layers(view) => {
                let layers = &mut self.layers;
                layers.renaming = layers.renaming.filter(|at| *at < view.layers.len());
                let mut lanes = view.pools.iter().flat_map(|pool| &pool.lanes);
                layers.lane = layers.lane.filter(|id| lanes.any(|lane| lane.id == *id));
                layers.view = Some(view);
            }
            StudioView::Form(view) => {
                self.form.drafts.retain(|_, (_, fault)| fault.is_some());
                self.form.view = Some(view);
            }
            StudioView::Checked { field, fault } => {
                let Some((text, problem)) = self.form.drafts.get_mut(&field) else {
                    return Vec::new();
                };
                *problem = fault;
                if fault.is_none() {
                    let text = text.clone();
                    return self.edit(vec![StudioEdit::FieldText { field, text }]);
                }
            }
        }
        Vec::new()
    }

    fn recipient(&mut self, index: u32, place: &Place) -> Vec<Effect> {
        self.merge.index = index;
        vec![Effect::Ask(StudioAsk::Recipient {
            index,
            arabic: place.arabic,
        })]
    }

    /// A file of recipients was chosen: a table with commas or tabs, or a JSON list.
    pub fn take_list(&mut self, name: &str, bytes: Vec<u8>) -> Vec<Effect> {
        let ends = |end: &str| name.to_ascii_lowercase().ends_with(end);
        let table = if ends(".json") {
            std::str::from_utf8(&bytes)
                .map_err(|_| WebErrorCode::BadFrame)
                .and_then(table_of_json)
                .map(String::into_bytes)
        } else {
            Ok(bytes)
        };
        match table {
            Ok(table) if table.is_empty() => self.tell(|t| &t.studio_list_unread),
            Ok(table) if table.len() <= MAX_RECIPIENT_BYTES as usize => {
                self.busy = true;
                self.note = None;
                vec![Effect::List(ends(".tsv") || ends(".tab"), table.into())]
            }
            Ok(_) | Err(WebErrorCode::Limit) => self.tell(|t| &t.studio_list_large),
            Err(_) => self.tell(|t| &t.studio_list_unread),
        }
    }

    /// Another PDF was chosen, to go after the last page.
    pub fn take_pdf(&mut self, bytes: &[u8]) -> Vec<Effect> {
        if bytes.len() > MAX_IMPORT_BYTES {
            return self.tell(|t| &t.studio_pdf_large);
        }
        if !bytes.starts_with(b"%PDF-") {
            return self.tell(|t| &t.studio_pdf_unread);
        }
        let parts = bytes.chunks(MAX_IMPORT_CHUNK_BYTES);
        let count = parts.len();
        let parts = parts
            .enumerate()
            .map(|(index, part)| StudioEdit::PagesAppend {
                first: index == 0,
                last: index + 1 == count,
                bytes: part.to_vec(),
            });
        self.edit(parts.collect())
    }

    /// An area of a page was marked, for removing what is in it.
    pub fn mark(&mut self, slot: PageSlotId, area: SlotRect) {
        let is_known = self.form.marks.contains(&(slot, area));
        if area.x0 < area.x1 && area.y0 < area.y1 && !is_known {
            self.form.marks.push((slot, area));
        }
    }

    /// Do what a control is for. `value` is what a field, a list or a tick box has now.
    pub fn act(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        match act {
            Act::Tab(tab) => {
                self.tab = tab;
                self.form.drawing = false;
                self.note = None;
                Vec::new()
            }
            Act::PickList
            | Act::Insert(_)
            | Act::FieldName
            | Act::InsertNamed
            | Act::Step(_)
            | Act::LettersFrom
            | Act::LettersTo
            | Act::MakeLetters => self.act_on_merge(act, value, place),
            Act::UseSelection
            | Act::PivotRow(_)
            | Act::PivotColumn(_)
            | Act::PivotFilter(_)
            | Act::PivotValue(_)
            | Act::PivotBy(_)
            | Act::PivotKeep(..)
            | Act::PivotAt
            | Act::MakePivot
            | Act::RefreshPivot => self.act_on_pivot(act, value, place),
            Act::EditSlides
            | Act::Layout(_)
            | Act::LayoutOn(_)
            | Act::Design(_)
            | Act::Background
            | Act::Theme(_)
            | Act::AddShape(_)
            | Act::Shape(_)
            | Act::ShapeName
            | Act::ShapeColor
            | Act::ShapeSide(_)
            | Act::RemoveShape => self.act_on_deck(act, value, place),
            Act::Layer(_)
            | Act::HideLayer(_)
            | Act::LockLayer(_)
            | Act::RenameLayer(_)
            | Act::LayerName
            | Act::NewLayer
            | Act::AddLayer
            | Act::PoolTitle
            | Act::PoolLanes
            | Act::PoolDown
            | Act::AddPool
            | Act::Lane(_)
            | Act::LaneSize
            | Act::LaneName
            | Act::AddLane
            | Act::ArrangeBy
            | Act::ArrangeNow
            | Act::SaveVisio => self.act_on_layers(act, value, place),
            Act::Field(_)
            | Act::Choice(_)
            | Act::Mark(..)
            | Act::Item(..)
            | Act::ClearForm
            | Act::Edge(_)
            | Act::AllPages
            | Act::Crop
            | Act::PickPdf
            | Act::Draw
            | Act::MarkFound
            | Act::DropMarks
            | Act::Redact => self.act_on_pdf(act, value, place),
        }
    }

    fn act_on_merge(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let merge = &mut self.merge;
        match act {
            Act::PickList => return vec![Effect::PickList],
            Act::Insert(index) => {
                let key = merge.columns.get(index).filter(|key| is_key(key));
                return key.map_or_else(Vec::new, |key| vec![Effect::Insert(merge_marker(key))]);
            }
            Act::FieldName => merge.name = value.trim().to_owned(),
            Act::InsertNamed => {
                if !is_key(&merge.name) {
                    return self.tell(|t| &t.studio_name_needed);
                }
                let key = std::mem::take(&mut merge.name);
                return vec![Effect::Insert(merge_marker(&key))];
            }
            Act::Step(on) => {
                let last = merge.rows.saturating_sub(1);
                let next = if on {
                    (merge.index + 1).min(last)
                } else {
                    merge.index.saturating_sub(1)
                };
                if next != merge.index {
                    return self.recipient(next, place);
                }
            }
            Act::LettersFrom => merge.range.0 = number(value).unwrap_or(merge.range.0),
            Act::LettersTo => merge.range.1 = number(value).unwrap_or(merge.range.1),
            Act::MakeLetters => {
                let (from, to) = merge.range;
                if from == 0 || from > to || to > merge.rows {
                    return self.tell(|t| &t.studio_range_wrong);
                }
                if to - from >= MAX_MERGE_LETTERS {
                    return self.tell(|t| &t.studio_letters_many);
                }
                self.busy = true;
                self.note = None;
                return vec![Effect::Ask(StudioAsk::Letters {
                    first: from - 1,
                    count: to - from + 1,
                    arabic: place.arabic,
                })];
            }
            _ => {}
        }
        Vec::new()
    }

    fn act_on_pivot(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let pivot = &mut self.pivot;
        let layout = &mut pivot.layout;
        // Take a field out of a part, or put it at its end.
        fn turn(part: &mut Vec<u8>, field: u8) -> bool {
            if let Some(at) = part.iter().position(|other| *other == field) {
                part.remove(at);
            } else if part.len() < MAX_PIVOT_FIELDS {
                part.push(field);
                return true;
            }
            false
        }
        match act {
            Act::UseSelection => {
                pivot.asked = Some(place.cells);
                pivot.view = None;
                self.note = None;
                return self.refresh(place);
            }
            Act::PivotRow(field) => {
                if turn(&mut layout.rows, field) {
                    layout.columns.retain(|other| *other != field);
                }
            }
            Act::PivotColumn(field) => {
                if turn(&mut layout.columns, field) {
                    layout.rows.retain(|other| *other != field);
                }
            }
            Act::PivotFilter(field) => {
                let old = layout.filters.len();
                layout.filters.retain(|filter| filter.field != field);
                if layout.filters.len() == old && old < MAX_PIVOT_FIELDS {
                    layout.filters.push(PivotFilter {
                        field,
                        keep: Vec::new(),
                    });
                }
            }
            Act::PivotValue(field) => {
                let old = layout.values.len();
                layout.values.retain(|(other, _)| *other != field);
                if layout.values.len() == old && old < MAX_PIVOT_FIELDS {
                    layout.values.push((field, Summary::Sum));
                }
            }
            Act::PivotBy(index) => {
                let by = value
                    .parse()
                    .ok()
                    .and_then(|at: usize| Summary::ALL.get(at));
                if let (Some(value), Some(by)) = (layout.values.get_mut(index), by) {
                    value.1 = *by;
                }
            }
            Act::PivotKeep(index, at) => {
                let Some(filter) = layout.filters.get_mut(index) else {
                    return Vec::new();
                };
                let fields = pivot.view.as_ref().map(|view| &view.fields);
                let known = fields.and_then(|fields| fields.get(usize::from(filter.field)));
                let Some(known) = known.map(|field| &field.values) else {
                    return Vec::new();
                };
                let Some(text) = known.get(at) else {
                    return Vec::new();
                };
                // Nothing kept by name means that all of them are.
                if filter.keep.is_empty() {
                    filter.keep.clone_from(known);
                }
                if let Some(old) = filter.keep.iter().position(|kept| kept == text) {
                    if filter.keep.len() > 1 {
                        filter.keep.remove(old);
                    }
                } else {
                    filter.keep.push(text.clone());
                }
                if known.len() < MAX_STUDIO_CHOICES
                    && known.iter().all(|text| filter.keep.contains(text))
                {
                    filter.keep.clear();
                }
            }
            Act::PivotAt => value.trim().clone_into(&mut pivot.at),
            Act::MakePivot => {
                let Some(view) = &pivot.view else {
                    return Vec::new();
                };
                if !layout.is_whole() {
                    return self.tell(|t| &t.studio_pivot_values);
                }
                let (rtl, date) = (place.arabic, place.today);
                let layout = layout.clone();
                let edit = match (&view.layout, pivot.asked) {
                    (Some(_), Some(cells)) => StudioEdit::PivotChange {
                        at: corner(cells),
                        layout,
                        rtl,
                        date,
                    },
                    _ => {
                        let Some((row, col)) = parse_a1_jump(&pivot.at) else {
                            return self.tell(|t| &t.studio_cell_wrong);
                        };
                        let at = CellRef {
                            sheet: view.source.sheet,
                            row: RowId(row),
                            col: ColId(col),
                        };
                        let source = view.source;
                        // The panel goes on with the new PivotTable.
                        pivot.asked = Some(GridArea {
                            sheet: at.sheet,
                            start_row: row,
                            start_col: col,
                            end_row: row,
                            end_col: col,
                        });
                        StudioEdit::PivotCreate {
                            source,
                            at,
                            layout,
                            rtl,
                            date,
                        }
                    }
                };
                return self.edit(vec![edit]);
            }
            Act::RefreshPivot => {
                if let Some(cells) = pivot.asked {
                    return self.edit(vec![StudioEdit::PivotRefresh {
                        at: corner(cells),
                        rtl: place.arabic,
                        date: place.today,
                    }]);
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Put the chosen object back changed.
    fn put_shape(&mut self, change: impl FnOnce(&mut DesignShape)) -> Vec<Effect> {
        let deck = &self.deck;
        let shape = deck.view.as_ref().and_then(|view| {
            let design = view.designs.get(deck.design)?;
            design.shapes.get(deck.shape?)
        });
        let Some(mut shape) = shape.cloned() else {
            return Vec::new();
        };
        change(&mut shape);
        let design = deck.design as u16;
        self.edit(vec![StudioEdit::DesignPut { design, shape }])
    }

    fn act_on_deck(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let deck = &mut self.deck;
        let design = deck.design as u16;
        match act {
            Act::EditSlides => return vec![Effect::EditSlides],
            Act::Layout(index) => deck.layout = index,
            Act::LayoutOn(all) => {
                deck.all = all;
                let slides = if all {
                    place.slides.clone()
                } else {
                    place.slide.into_iter().collect()
                };
                let layout = deck.layout as u16;
                if !slides.is_empty() {
                    return self.edit(vec![StudioEdit::LayoutApply {
                        slides,
                        layout,
                        rtl: place.arabic,
                    }]);
                }
            }
            Act::Design(_) => {
                deck.design = value.parse().unwrap_or(0);
                deck.shape = None;
            }
            Act::Background => {
                if let Some(color) = color_of(value) {
                    return self.edit(vec![StudioEdit::DesignBackground { design, color }]);
                }
            }
            Act::Theme(theme) => return self.edit(vec![StudioEdit::DesignColors { theme }]),
            Act::AddShape(kind) => {
                let Some(view) = &deck.view else {
                    return Vec::new();
                };
                let [width, height] = view.size.map(|side| side.min(MAX_STUDIO_PX as u32) as i32);
                let color = match kind {
                    DesignKind::Title | DesignKind::Body => None,
                    _ => Some(view.accent),
                };
                let shape = DesignShape {
                    id: 0,
                    kind,
                    name: String::new(),
                    bounds: [
                        width / 4,
                        height / 4,
                        (width / 2).max(1),
                        (height / 4).max(1),
                    ],
                    color,
                    points: if kind == DesignKind::Title { 36 } else { 18 },
                    rtl: place.arabic,
                };
                return self.edit(vec![StudioEdit::DesignPut { design, shape }]);
            }
            Act::Shape(index) => {
                deck.shape = Some(index).filter(|index| deck.shape != Some(*index));
            }
            Act::ShapeName => {
                let name = value.trim().to_owned();
                return self.put_shape(|shape| shape.name = name);
            }
            Act::ShapeColor => {
                if let Some(color) = color_of(value) {
                    return self.put_shape(|shape| shape.color = Some(color));
                }
            }
            Act::ShapeSide(side) => {
                let is_size = side > 1;
                return match signed(value).filter(|size| !is_size || *size > 0) {
                    Some(size) if side < 4 => self.put_shape(|shape| shape.bounds[side] = size),
                    _ => self.tell(|t| &t.studio_number_wrong),
                };
            }
            Act::RemoveShape => {
                let shape = deck.view.as_ref().and_then(|view| {
                    let design = view.designs.get(deck.design)?;
                    Some(design.shapes.get(deck.shape?)?.id)
                });
                if let Some(shape) = shape {
                    deck.shape = None;
                    return self.edit(vec![StudioEdit::DesignRemove { design, shape }]);
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn change_layer(
        &mut self,
        index: usize,
        change: impl FnOnce(&mut String, &mut bool, &mut bool),
    ) -> Vec<Effect> {
        let view = self.layers.view.as_ref();
        let Some((view, layer)) = view.and_then(|view| Some((view, view.layers.get(index)?)))
        else {
            return Vec::new();
        };
        let page = view.page;
        let mut layer = layer.clone();
        change(&mut layer.name, &mut layer.hidden, &mut layer.locked);
        self.edit(vec![StudioEdit::LayerChange {
            page,
            layer: index as u16,
            name: layer.name,
            hidden: layer.hidden,
            locked: layer.locked,
        }])
    }

    fn act_on_layers(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let layers = &mut self.layers;
        let page = layers.view.as_ref().map_or(place.page, |view| view.page);
        let short = |text: &str| {
            Some(text.trim().to_owned())
                .filter(|name| !name.is_empty() && name.len() <= MAX_LAYER_NAME_BYTES)
        };
        match act {
            Act::Layer(index) => {
                let layer = index as u16;
                return self.edit(vec![StudioEdit::LayerActive { page, layer }]);
            }
            Act::HideLayer(index) => {
                return self.change_layer(index, |_, hidden, _| *hidden = !*hidden);
            }
            Act::LockLayer(index) => {
                return self.change_layer(index, |_, _, locked| *locked = !*locked);
            }
            Act::RenameLayer(index) => {
                layers.renaming = Some(index).filter(|index| layers.renaming != Some(*index));
            }
            Act::LayerName => {
                let Some(index) = layers.renaming.take() else {
                    return Vec::new();
                };
                let Some(name) = short(value) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                return self.change_layer(index, |old, _, _| *old = name);
            }
            Act::NewLayer => value.trim().clone_into(&mut layers.name),
            Act::AddLayer => {
                let Some(name) = short(&layers.name) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                layers.name.clear();
                return self.edit(vec![StudioEdit::LayerAdd { page, name }]);
            }
            Act::PoolTitle => value.trim().clone_into(&mut layers.title),
            Act::PoolLanes => {
                let most = MAX_NEW_LANES as u32;
                layers.lanes = number(value).map_or(layers.lanes, |count| count.clamp(1, most));
            }
            Act::PoolDown => layers.down = !layers.down,
            Act::AddPool => {
                let word = if place.arabic { "المسار" } else { "Lane" };
                let lanes = (1..=layers.lanes).map(|number| format!("{word} {number}"));
                let edit = StudioEdit::PoolInsert {
                    page,
                    x: 0,
                    y: 0,
                    title: layers.title.clone(),
                    lanes: lanes.collect(),
                    down: layers.down,
                    rtl: place.arabic,
                };
                return self.edit(vec![edit]);
            }
            Act::Lane(id) => layers.lane = Some(id).filter(|id| layers.lane != Some(*id)),
            Act::LaneSize => {
                let size = number(value)
                    .filter(|size| (MIN_LANE_PX..=MAX_STUDIO_PX as u32).contains(size));
                return match (layers.lane, size) {
                    (Some(lane), Some(size)) => {
                        self.edit(vec![StudioEdit::LaneSize { page, lane, size }])
                    }
                    _ => self.tell(|t| &t.studio_number_wrong),
                };
            }
            Act::LaneName => value.trim().clone_into(&mut layers.lane_name),
            Act::AddLane => {
                let Some(part) = layers.lane else {
                    return Vec::new();
                };
                let Some(name) = short(&layers.lane_name) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                layers.lane_name.clear();
                return self.edit(vec![StudioEdit::LaneAdd { page, part, name }]);
            }
            Act::ArrangeBy => layers.by = value.parse().unwrap_or(0),
            Act::ArrangeNow => {
                if let Some(by) = Arrange::ALL.get(layers.by) {
                    return self.edit(vec![StudioEdit::Arrange { page, by: *by }]);
                }
            }
            Act::SaveVisio => return vec![Effect::SaveVisio],
            _ => {}
        }
        Vec::new()
    }

    /// Text goes into a field once the worker says that the field takes it.
    fn type_into(&mut self, field: u16, text: String) -> Vec<Effect> {
        if text.len() > MAX_FIELD_TEXT_BYTES {
            self.form
                .drafts
                .insert(field, (text, Some(FieldFault::TooLong)));
            return Vec::new();
        }
        self.form.drafts.insert(field, (text.clone(), None));
        vec![Effect::Ask(StudioAsk::Check { field, text })]
    }

    fn act_on_pdf(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let known = |form: &Form, field: u16| -> Option<FieldView> {
            let view = form.view.as_ref()?;
            view.fields.get(usize::from(field)).cloned()
        };
        match act {
            Act::Field(field) => return self.type_into(field, value.to_owned()),
            Act::Choice(field) => {
                let Some(shown) = known(&self.form, field) else {
                    return Vec::new();
                };
                let at: usize = value.parse().unwrap_or(0);
                let text = choices(&shown).into_iter().nth(at).unwrap_or_default();
                return self.type_into(field, text);
            }
            Act::Mark(field, button) => {
                let Some(shown) = known(&self.form, field) else {
                    return Vec::new();
                };
                // A ticked box is cleared. One of several buttons stays chosen.
                let is_on = shown.on == Some(button);
                let clears = is_on && shown.kind == FieldKind::CheckBox;
                if !is_on || clears {
                    let button = Some(button).filter(|_| !clears);
                    return self.edit(vec![StudioEdit::FieldMark { field, button }]);
                }
            }
            Act::Item(field, item) => {
                let Some(shown) = known(&self.form, field) else {
                    return Vec::new();
                };
                let mut items = shown.items.clone();
                if let Some(at) = items.iter().position(|other| *other == item) {
                    items.remove(at);
                } else {
                    if !shown.multiple {
                        items.clear();
                    }
                    items.push(item);
                    items.sort_unstable();
                }
                return self.edit(vec![StudioEdit::FieldItems { field, items }]);
            }
            Act::ClearForm => {
                self.form.drafts.clear();
                return self.edit(vec![StudioEdit::FormClear]);
            }
            Act::Edge(edge) => {
                let part = number(value).filter(|part| *part <= 90);
                match (self.form.edges.get_mut(edge), part) {
                    (Some(edge), Some(part)) => *edge = part as u16,
                    _ => return self.tell(|t| &t.studio_number_wrong),
                }
            }
            Act::AllPages => self.form.all = !self.form.all,
            Act::Crop => {
                let [left, top, right, bottom] = self.form.edges;
                if left + right > 90 || top + bottom > 90 {
                    return self.tell(|t| &t.studio_crop_wrong);
                }
                if [left, top, right, bottom] == [0; 4] {
                    return self.tell(|t| &t.studio_crop_none);
                }
                let pages = if self.form.all {
                    place.slots.clone()
                } else {
                    place.slot.into_iter().collect()
                };
                let edges = self.form.edges.map(|part| part * 10);
                self.form.edges = [0; 4];
                return self.edit(vec![StudioEdit::PagesCrop { pages, edges }]);
            }
            Act::PickPdf => return vec![Effect::PickPdf],
            Act::Draw => self.form.drawing = !self.form.drawing,
            Act::MarkFound => {
                for (slot, area) in &place.found {
                    self.mark(*slot, *area);
                }
            }
            Act::DropMarks => self.form.marks.clear(),
            Act::Redact => {
                let mut edits: Vec<StudioEdit> = Vec::new();
                for (slot, area) in &self.form.marks {
                    let same = edits.iter_mut().rev().find_map(|edit| match edit {
                        StudioEdit::Redact { page, areas }
                            if page == slot && areas.len() < MAX_REDACT_AREAS =>
                        {
                            Some(areas)
                        }
                        _ => None,
                    });
                    match same {
                        Some(areas) => areas.push(*area),
                        None => edits.push(StudioEdit::Redact {
                            page: *slot,
                            areas: vec![*area],
                        }),
                    }
                }
                if edits.is_empty() {
                    return self.tell(|t| &t.studio_redact_none);
                }
                self.form.drawing = false;
                let effects = self.edit(edits);
                self.form.sent = !effects.is_empty();
                return effects;
            }
            _ => {}
        }
        Vec::new()
    }

    /// Everything the panel shows below its title.
    pub fn rows(&self, place: &Place, t: &LocaleStrings) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.engine {
            Some(WebEngine::Nosos) => self.merge_rows(&mut rows, t),
            Some(WebEngine::Jadawel) => self.pivot_rows(&mut rows, t),
            Some(WebEngine::Shara2e7) => self.deck_rows(&mut rows, place, t),
            Some(WebEngine::Rosoom) => self.layer_rows(&mut rows, t),
            Some(WebEngine::Wathaeq) => self.pdf_rows(&mut rows, place, t),
            None => {}
        }
        if self.busy {
            rows.push(say(t.studio_working.clone()));
        }
        if let Some((text, bad)) = self.note {
            rows.push(Row::Note {
                text: text(t).clone(),
                bad,
            });
        }
        rows
    }

    fn merge_rows(&self, rows: &mut Vec<Row>, t: &LocaleStrings) {
        let merge = &self.merge;
        rows.push(head(&t.studio_recipients));
        if merge.rows > 0 {
            let count = merge.rows.to_string();
            rows.push(say(t.studio_recipient_count.replace("{count}", &count)));
        } else {
            rows.push(say(t.studio_list_hint.clone()));
        }
        rows.push(Row::Actions(vec![Button {
            main: merge.rows == 0,
            off: self.busy,
            ..button(Act::PickList, &t.studio_choose_list)
        }]));

        rows.push(head(&t.studio_merge_fields));
        if !merge.columns.is_empty() {
            let items = merge.columns.iter().enumerate().map(|(index, name)| Item {
                label: name.clone(),
                meta: if merge.used.contains(name) {
                    t.studio_in_letter.clone()
                } else {
                    String::new()
                },
                pick: None,
                on: false,
                tools: vec![Button {
                    off: !is_key(name),
                    ..tool(Act::Insert(index), Icon::Add, &t.studio_insert_field)
                }],
            });
            rows.push(Row::Items(items.collect()));
        }
        rows.push(Row::Field(field(
            Act::FieldName,
            &t.studio_field_name,
            merge.name.clone(),
        )));
        rows.push(Row::Actions(vec![button(
            Act::InsertNamed,
            &t.studio_insert_field,
        )]));
        let unknown: Vec<&str> = merge
            .used
            .iter()
            .filter(|name| !merge.columns.is_empty() && !merge.columns.contains(name))
            .map(String::as_str)
            .collect();
        if !unknown.is_empty() {
            rows.push(Row::Note {
                text: t
                    .studio_fields_unknown
                    .replace("{fields}", &unknown.join(" · ")),
                bad: true,
            });
        }
        if merge.rows == 0 {
            return;
        }

        rows.push(head(&t.studio_preview));
        let shown = t
            .studio_recipient_of
            .replace("{number}", &(merge.index + 1).to_string())
            .replace("{count}", &merge.rows.to_string());
        rows.push(Row::Items(vec![Item {
            label: shown,
            meta: String::new(),
            pick: None,
            on: false,
            tools: vec![
                Button {
                    off: merge.index == 0,
                    ..tool(Act::Step(false), Icon::Previous, &t.studio_previous)
                },
                Button {
                    off: merge.index + 1 >= merge.rows,
                    ..tool(Act::Step(true), Icon::Next, &t.studio_next)
                },
            ],
        }]));
        let pairs = merge.columns.iter().cloned();
        rows.push(Row::Pairs(pairs.zip(merge.values.clone()).collect()));

        rows.push(head(&t.studio_letters));
        rows.push(Row::Fields(vec![
            number_field(Act::LettersFrom, &t.studio_from, merge.range.0),
            number_field(Act::LettersTo, &t.studio_to, merge.range.1),
        ]));
        rows.push(Row::Actions(vec![Button {
            main: true,
            off: self.busy || !unknown.is_empty(),
            ..button(Act::MakeLetters, &t.studio_make_letters)
        }]));
    }

    fn pivot_rows(&self, rows: &mut Vec<Row>, t: &LocaleStrings) {
        let pivot = &self.pivot;
        let layout = &pivot.layout;
        rows.push(head(&t.studio_source));
        let Some(view) = &pivot.view else {
            return;
        };
        let source = view.source;
        rows.push(Row::Items(vec![Item {
            label: format!(
                "{}:{}",
                a1_address(source.start_row, source.start_col),
                a1_address(source.end_row, source.end_col)
            ),
            meta: if view.layout.is_some() {
                t.studio_pivot_made.clone()
            } else {
                String::new()
            },
            pick: None,
            on: false,
            tools: Vec::new(),
        }]));
        rows.push(Row::Actions(vec![button(
            Act::UseSelection,
            &t.studio_use_selection,
        )]));
        if !view.ready {
            rows.push(Row::Note {
                text: t.studio_pivot_headings.clone(),
                bad: true,
            });
            return;
        }

        rows.push(head(&t.studio_fields));
        let items = view.fields.iter().zip(0u8..).map(|(name, field)| {
            let pressed = |act, icon, label: &str, on| Button {
                on: Some(on),
                ..tool(act, icon, label)
            };
            Item {
                label: name.name.clone(),
                meta: String::new(),
                pick: None,
                on: false,
                tools: vec![
                    pressed(
                        Act::PivotRow(field),
                        Icon::Rows,
                        &t.studio_rows,
                        layout.rows.contains(&field),
                    ),
                    pressed(
                        Act::PivotColumn(field),
                        Icon::Columns,
                        &t.studio_columns,
                        layout.columns.contains(&field),
                    ),
                    pressed(
                        Act::PivotFilter(field),
                        Icon::Filter,
                        &t.studio_filter,
                        layout.filters.iter().any(|filter| filter.field == field),
                    ),
                    pressed(
                        Act::PivotValue(field),
                        Icon::Sum,
                        &t.studio_values,
                        layout.values.iter().any(|(value, _)| *value == field),
                    ),
                ],
            }
        });
        rows.push(Row::Items(items.collect()));

        let name_of = |field: u8| {
            let field = view.fields.get(usize::from(field));
            field.map_or_else(String::new, |field| field.name.clone())
        };
        let by_names: Vec<String> = [
            &t.studio_sum,
            &t.studio_count,
            &t.studio_count_numbers,
            &t.studio_average,
            &t.studio_smallest,
            &t.studio_largest,
        ]
        .map(String::clone)
        .into();
        for (index, (field, by)) in layout.values.iter().enumerate() {
            rows.push(Row::Pick {
                act: Act::PivotBy(index),
                label: t.studio_summed_by.replace("{field}", &name_of(*field)),
                options: by_names.clone(),
                at: (Summary::ALL.iter().position(|other| other == by)).unwrap_or(0),
                must: false,
                off: false,
            });
        }
        for (index, filter) in layout.filters.iter().enumerate() {
            rows.push(head(
                &t.studio_kept_of.replace("{field}", &name_of(filter.field)),
            ));
            let field = view.fields.get(usize::from(filter.field));
            let values = field.map_or(&[][..], |field| field.values.as_slice());
            for (at, value) in values.iter().enumerate() {
                rows.push(Row::Check {
                    act: Act::PivotKeep(index, at),
                    label: value.clone(),
                    on: filter.keep.is_empty() || filter.keep.contains(value),
                    off: false,
                });
            }
        }

        let is_there = view.layout.is_some();
        if !is_there {
            rows.push(Row::Field(field(
                Act::PivotAt,
                &t.studio_pivot_at,
                pivot.at.clone(),
            )));
        }
        let mut buttons = vec![Button {
            main: true,
            off: self.busy,
            ..button(
                Act::MakePivot,
                if is_there {
                    &t.studio_apply
                } else {
                    &t.studio_make_pivot
                },
            )
        }];
        if is_there {
            buttons.push(Button {
                off: self.busy,
                ..button(Act::RefreshPivot, &t.studio_refresh)
            });
        }
        rows.push(Row::Actions(buttons));
    }

    fn deck_rows(&self, rows: &mut Vec<Row>, place: &Place, t: &LocaleStrings) {
        let deck = &self.deck;
        if !place.can_edit {
            rows.push(say(t.studio_deck_viewing.clone()));
            rows.push(Row::Actions(vec![Button {
                main: true,
                ..button(Act::EditSlides, &t.studio_edit_slides)
            }]));
            return;
        }
        let Some(view) = &deck.view else {
            return;
        };
        rows.push(head(&t.studio_slide_layout));
        let layouts = view.layouts.iter().enumerate().map(|(index, name)| Item {
            label: name.clone(),
            meta: String::new(),
            pick: Some(Act::Layout(index)),
            on: index == deck.layout,
            tools: Vec::new(),
        });
        rows.push(Row::Items(layouts.collect()));
        let none = self.busy || view.layouts.is_empty();
        rows.push(Row::Actions(vec![
            Button {
                main: true,
                off: none || place.slide.is_none(),
                ..button(Act::LayoutOn(false), &t.studio_this_slide)
            },
            Button {
                off: none,
                ..button(Act::LayoutOn(true), &t.studio_all_slides)
            },
        ]));

        rows.push(head(&t.studio_theme));
        rows.push(Row::Swatches(
            THEMES
                .iter()
                .zip(0u8..)
                .map(|(color, theme)| {
                    let name = t
                        .studio_theme_name
                        .replace("{number}", &(theme + 1).to_string());
                    (Act::Theme(theme), name, *color, *color == view.accent)
                })
                .collect(),
        ));

        let Some(design) = view.designs.get(deck.design) else {
            return;
        };
        rows.push(head(&t.studio_master));
        let names = view.designs.iter().map(|design| {
            let kind = if design.master {
                &t.studio_a_master
            } else {
                &t.studio_a_layout
            };
            format!("{kind}: {}", design.name)
        });
        rows.push(Row::Pick {
            act: Act::Design(0),
            label: t.studio_edited_master.clone(),
            options: names.collect(),
            at: deck.design,
            must: false,
            off: false,
        });
        rows.push(Row::Color {
            act: Act::Background,
            label: t.studio_background.clone(),
            value: design.background.unwrap_or([255; 3]),
        });
        let shapes = design.shapes.iter().take(MAX_LISTED).enumerate();
        rows.push(Row::Items(
            shapes
                .map(|(index, shape)| Item {
                    label: if shape.name.is_empty() {
                        kind_name(shape.kind, t).clone()
                    } else {
                        shape.name.clone()
                    },
                    meta: kind_name(shape.kind, t).clone(),
                    pick: Some(Act::Shape(index)),
                    on: deck.shape == Some(index),
                    tools: Vec::new(),
                })
                .collect(),
        ));
        if let Some(shape) = deck.shape.and_then(|index| design.shapes.get(index)) {
            rows.push(Row::Field(field(
                Act::ShapeName,
                &t.studio_name,
                shape.name.clone(),
            )));
            let sides = [
                &t.studio_left,
                &t.studio_top,
                &t.studio_width,
                &t.studio_height,
            ];
            rows.push(Row::Fields(
                sides
                    .iter()
                    .zip(shape.bounds)
                    .enumerate()
                    .map(|(side, (label, value))| number_field(Act::ShapeSide(side), label, value))
                    .collect(),
            ));
            if shape.kind != DesignKind::Other {
                rows.push(Row::Color {
                    act: Act::ShapeColor,
                    label: t.studio_color.clone(),
                    value: shape.color.unwrap_or(view.accent),
                });
            }
            rows.push(Row::Actions(vec![button(
                Act::RemoveShape,
                &t.studio_remove,
            )]));
        }
        rows.push(head(&t.studio_add_object));
        let kinds = [
            DesignKind::Rectangle,
            DesignKind::Ellipse,
            DesignKind::Title,
            DesignKind::Body,
        ];
        rows.push(Row::Actions(
            kinds
                .map(|kind| Button {
                    off: self.busy,
                    ..button(Act::AddShape(kind), kind_name(kind, t))
                })
                .into(),
        ));
    }

    fn layer_rows(&self, rows: &mut Vec<Row>, t: &LocaleStrings) {
        let layers = &self.layers;
        let Some(view) = &layers.view else {
            return;
        };
        rows.push(head(&t.studio_layers_head));
        let items = view.layers.iter().enumerate().map(|(index, layer)| {
            let (seen, seen_name) = if layer.hidden {
                (Icon::Hidden, &t.studio_show_layer)
            } else {
                (Icon::Shown, &t.studio_hide_layer)
            };
            let (lock, lock_name) = if layer.locked {
                (Icon::Locked, &t.studio_unlock_layer)
            } else {
                (Icon::Unlocked, &t.studio_lock_layer)
            };
            Item {
                label: layer.name.clone(),
                meta: layer.items.to_string(),
                pick: Some(Act::Layer(index)),
                on: index == usize::from(view.active),
                tools: vec![
                    tool(Act::RenameLayer(index), Icon::Rename, &t.studio_rename),
                    tool(Act::HideLayer(index), seen, seen_name),
                    tool(Act::LockLayer(index), lock, lock_name),
                ],
            }
        });
        rows.push(Row::Items(items.collect()));
        if let Some(layer) = layers.renaming.and_then(|at| view.layers.get(at)) {
            rows.push(Row::Field(field(
                Act::LayerName,
                &t.studio_name,
                layer.name.clone(),
            )));
        }
        rows.push(Row::Field(field(
            Act::NewLayer,
            &t.studio_new_layer,
            layers.name.clone(),
        )));
        rows.push(Row::Actions(vec![button(
            Act::AddLayer,
            &t.studio_add_layer,
        )]));

        rows.push(head(&t.studio_lanes));
        for pool in &view.pools {
            if !pool.name.is_empty() {
                rows.push(say(pool.name.clone()));
            }
            let items = pool.lanes.iter().map(|lane| Item {
                label: lane.name.clone(),
                meta: lane.size.to_string(),
                pick: Some(Act::Lane(lane.id)),
                on: layers.lane == Some(lane.id),
                tools: Vec::new(),
            });
            rows.push(Row::Items(items.collect()));
            let chosen = pool.lanes.iter().find(|lane| layers.lane == Some(lane.id));
            if let Some(lane) = chosen {
                let size = if pool.down {
                    &t.studio_height
                } else {
                    &t.studio_width
                };
                rows.push(Row::Fields(vec![
                    number_field(Act::LaneSize, size, lane.size),
                    field(Act::LaneName, &t.studio_new_lane, layers.lane_name.clone()),
                ]));
                rows.push(Row::Actions(vec![button(Act::AddLane, &t.studio_add_lane)]));
            }
        }
        rows.push(Row::Fields(vec![
            field(Act::PoolTitle, &t.studio_pool_title, layers.title.clone()),
            number_field(Act::PoolLanes, &t.studio_lane_count, layers.lanes),
        ]));
        rows.push(Row::Check {
            act: Act::PoolDown,
            label: t.studio_pool_down.clone(),
            on: layers.down,
            off: false,
        });
        rows.push(Row::Actions(vec![button(Act::AddPool, &t.studio_add_pool)]));

        rows.push(head(&t.studio_arrange));
        let ways = [
            &t.studio_top_down,
            &t.studio_left_right,
            &t.studio_right_left,
            &t.studio_tree,
            &t.studio_organization,
            &t.studio_circle,
            &t.studio_organic,
            &t.studio_mind_map,
            &t.studio_compact,
        ];
        rows.push(Row::Pick {
            act: Act::ArrangeBy,
            label: t.studio_arrange_as.clone(),
            options: ways.map(String::clone).into(),
            at: layers.by,
            must: false,
            off: false,
        });
        rows.push(Row::Actions(vec![
            Button {
                main: true,
                off: self.busy,
                ..button(Act::ArrangeNow, &t.studio_arrange_now)
            },
            button(Act::SaveVisio, &t.studio_save_visio),
        ]));
    }

    fn pdf_rows(&self, rows: &mut Vec<Row>, place: &Place, t: &LocaleStrings) {
        let tabs = [&t.studio_form, &t.studio_pages, &t.studio_redact];
        rows.push(Row::Tabs(
            tabs.iter()
                .zip(0u8..)
                .map(|(label, tab)| Button {
                    on: Some(tab == self.tab),
                    ..button(Act::Tab(tab), label)
                })
                .collect(),
        ));
        if !place.can_edit {
            rows.push(Row::Note {
                text: t.studio_locked.clone(),
                bad: true,
            });
        }
        let off = self.busy || !place.can_edit;
        match self.tab {
            0 => self.form_rows(rows, place, t),
            1 => {
                rows.push(head(&t.studio_crop));
                rows.push(say(t.studio_crop_hint.clone()));
                let edges = [
                    &t.studio_left,
                    &t.studio_top,
                    &t.studio_right,
                    &t.studio_bottom,
                ];
                rows.push(Row::Fields(
                    edges
                        .iter()
                        .zip(self.form.edges)
                        .enumerate()
                        .map(|(edge, (label, part))| number_field(Act::Edge(edge), label, part))
                        .collect(),
                ));
                rows.push(Row::Check {
                    act: Act::AllPages,
                    label: t.studio_all_pages.clone(),
                    on: self.form.all,
                    off: false,
                });
                rows.push(Row::Actions(vec![Button {
                    main: true,
                    off,
                    ..button(Act::Crop, &t.studio_crop)
                }]));
                rows.push(head(&t.studio_add_pdf));
                rows.push(say(t.studio_add_pdf_hint.clone()));
                rows.push(Row::Actions(vec![Button {
                    off,
                    ..button(Act::PickPdf, &t.studio_choose_pdf)
                }]));
            }
            _ => {
                rows.push(say(t.studio_redact_hint.clone()));
                rows.push(Row::Actions(vec![
                    Button {
                        on: Some(self.form.drawing),
                        off,
                        ..button(Act::Draw, &t.studio_mark_area)
                    },
                    Button {
                        off: off || place.found.is_empty(),
                        ..button(Act::MarkFound, &t.studio_mark_found)
                    },
                ]));
                let count = self.form.marks.len();
                rows.push(say(t.studio_marks.replace("{count}", &count.to_string())));
                rows.push(Row::Actions(vec![
                    Button {
                        main: true,
                        off: off || count == 0,
                        ..button(Act::Redact, &t.studio_redact_now)
                    },
                    Button {
                        off: count == 0,
                        ..button(Act::DropMarks, &t.studio_drop_marks)
                    },
                ]));
            }
        }
    }

    fn form_rows(&self, rows: &mut Vec<Row>, place: &Place, t: &LocaleStrings) {
        let Some(view) = &self.form.view else {
            return;
        };
        if view.adobe_only {
            rows.push(Row::Note {
                text: t.studio_adobe_only.clone(),
                bad: true,
            });
        }
        if view.fields.is_empty() {
            rows.push(say(t.studio_no_fields.clone()));
            return;
        }
        rows.push(Row::Note {
            text: if view.missing > 0 {
                let count = view.missing.to_string();
                t.studio_missing.replace("{count}", &count)
            } else {
                t.studio_none_missing.clone()
            },
            bad: view.missing > 0,
        });
        for (shown, index) in view.fields.iter().zip(0u16..) {
            let label = if shown.label.is_empty() {
                (t.studio_field_number).replace("{number}", &(u32::from(index) + 1).to_string())
            } else {
                shown.label.clone()
            };
            let off = shown.read_only || !place.can_edit;
            let draft = self.form.drafts.get(&index);
            let text = draft.map_or(&shown.text, |(text, _)| text);
            match shown.kind {
                FieldKind::Combo if !shown.options.is_empty() => {
                    let options = choices(shown);
                    rows.push(Row::Pick {
                        act: Act::Choice(index),
                        label,
                        at: options.iter().position(|o| o == text).unwrap_or(0),
                        options,
                        must: shown.required,
                        off,
                    });
                }
                FieldKind::Text | FieldKind::Combo => {
                    let fault = draft.and_then(|(_, fault)| *fault);
                    rows.push(Row::Field(Field {
                        lines: shown.multiline,
                        must: shown.required,
                        off,
                        problem: fault.map(|fault| fault_text(fault, t).clone()),
                        ..field(Act::Field(index), &label, text.clone())
                    }));
                }
                FieldKind::CheckBox | FieldKind::Radio => {
                    let several = shown.options.len() > 1;
                    if several {
                        rows.push(head(&label));
                    }
                    for button in 0..shown.options.len() as u16 {
                        rows.push(Row::Check {
                            act: Act::Mark(index, button),
                            label: if several {
                                format!("{label} {}", button + 1)
                            } else {
                                label.clone()
                            },
                            on: shown.on == Some(button),
                            off,
                        });
                    }
                }
                FieldKind::List => {
                    rows.push(head(&label));
                    for (option, item) in shown.options.iter().zip(0u16..) {
                        rows.push(Row::Check {
                            act: Act::Item(index, item),
                            label: option.clone(),
                            on: shown.items.contains(&item),
                            off,
                        });
                    }
                }
            }
        }
        if view.more {
            rows.push(say(t.studio_more_fields.clone()));
        }
        rows.push(Row::Actions(vec![Button {
            off: self.busy || !place.can_edit,
            ..button(Act::ClearForm, &t.studio_clear_form)
        }]));
    }

    /// Whether the panel is about the part of the document that [`Place::page`] names.
    pub fn is_behind(&self, place: &Place) -> bool {
        let shown = self.layers.view.as_ref();
        self.open && shown.is_some_and(|view| view.page != place.page)
    }
}

fn corner(cells: GridArea) -> CellRef {
    CellRef {
        sheet: cells.sheet,
        row: RowId(cells.start_row),
        col: ColId(cells.start_col),
    }
}

/// The choices of a drop-down list: nothing, what it has now, and its options.
fn choices(field: &FieldView) -> Vec<String> {
    let mut all = vec![String::new()];
    if !field.text.is_empty() && !field.options.contains(&field.text) {
        all.push(field.text.clone());
    }
    all.extend(field.options.iter().filter(|o| !o.is_empty()).cloned());
    all
}

fn kind_name(kind: DesignKind, t: &LocaleStrings) -> &String {
    match kind {
        DesignKind::Rectangle => &t.studio_rectangle,
        DesignKind::Ellipse => &t.studio_ellipse,
        DesignKind::Rounded => &t.studio_rounded,
        DesignKind::Triangle => &t.studio_triangle,
        DesignKind::Title => &t.studio_title_box,
        DesignKind::Body => &t.studio_body_box,
        DesignKind::Other => &t.studio_other_object,
    }
}

fn fault_text(fault: FieldFault, t: &LocaleStrings) -> &String {
    match fault {
        FieldFault::ReadOnly => &t.studio_fault_read_only,
        FieldFault::Date => &t.studio_fault_date,
        FieldFault::Number => &t.studio_fault_number,
        FieldFault::Digits => &t.studio_fault_digits,
        FieldFault::Letter => &t.studio_fault_letter,
        FieldFault::TooLong => &t.studio_fault_long,
    }
}
