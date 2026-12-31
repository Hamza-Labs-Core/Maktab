//! The side panel of the open document: mail merge, PivotTables, slide layouts, diagram
//! layers and lanes, and PDF forms.
//!
//! This holds what the panel knows and decides what a press or a typed value does. It says
//! what to show as a list of [`Row`]s, so all of it can be tested without a browser. A
//! recipient list and what is typed here are never stored or logged.

use crate::jadawel::{a1_address, normalize_numeric_control, parse_a1_jump, typed_number};
use crate::locale::LocaleStrings;
use crate::supervisor::StudioTopic;
use maktab_protocol::web::pdf::{PageSlotId, SlotRect};
use maktab_protocol::web::sheet::{CellRef, CivilDate, ColId, RowId};
use maktab_protocol::web::studio::{
    Arrange, DesignKind, DesignShape, DesignsView, FieldFault, FieldKind, FieldView, FormView,
    GridArea, LayerView, LayersView, PivotFilter, PivotLayout, PivotView, StudioAsk, StudioEdit,
    StudioView, Summary, MAX_FIELD_TEXT_BYTES, MAX_IMPORT_BYTES, MAX_IMPORT_CHUNK_BYTES,
    MAX_LAYER_NAME_BYTES, MAX_MERGE_LETTERS, MAX_NEW_LANES, MAX_PIVOT_FIELDS, MAX_RECIPIENT_BYTES,
    MAX_STUDIO_NAME_BYTES, MAX_STUDIO_PX, MIN_LANE_PX,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};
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

/// Most recipients of a list and most values of all of them, which are the limits of the
/// worker that reads the list.
const MAX_RECIPIENTS: usize = 10_000;
const MAX_RECIPIENT_CELLS: usize = 250_000;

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
    /// For those who do not draw: a marked area that is added, chosen, placed and taken away
    /// with the controls of the panel.
    AddArea,
    Area(usize),
    DropArea(usize),
    AreaSide(usize),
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
    /// The save that [`StudioState::hold_save`] held back. The edits before it are in the file.
    Save,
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
    /// The PDF page that is shown, how far it is turned, and all pages that are known.
    pub slot: Option<PageSlotId>,
    pub turned: u16,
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
            cells: GridArea::default(),
            page: 0,
            slide: None,
            slides: Vec::new(),
            slot: None,
            turned: 0,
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

/// What became of a text that was typed into a form field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fate {
    /// The worker is asked whether the field takes it.
    Asked,
    /// It is on its way into the document.
    Sent,
    Refused(FieldFault),
}

#[derive(Clone, Debug)]
struct Draft {
    field: u16,
    /// Counts what was typed, so that an answer about an older text is not taken for one
    /// about this.
    number: u32,
    text: String,
    fate: Fate,
}

#[derive(Clone, Debug, Default)]
struct Form {
    view: Option<FormView>,
    /// Typed text the document does not have yet, one for each field.
    drafts: Vec<Draft>,
    typed: u32,
    /// A save waits until the worker has said something about every draft.
    save_waits: bool,
    edges: [u16; 4],
    all: bool,
    marks: Vec<(PageSlotId, SlotRect)>,
    /// The marked area that the fields of the panel are about.
    area: Option<usize>,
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

/// Goes through a JSON list of recipients. Only what such a list can have is read, a value
/// at a time, so that a list that is too long is given up early.
struct Json<'a> {
    text: &'a str,
}

impl<'a> Json<'a> {
    /// The next character that is not a space.
    fn peek(&mut self) -> u8 {
        self.text = self.text.trim_start_matches([' ', '\n', '\r', '\t']);
        self.text.as_bytes().first().copied().unwrap_or(0)
    }

    fn takes(&mut self, sign: u8) -> bool {
        let is_next = self.peek() == sign;
        if is_next {
            self.text = &self.text[1..];
        }
        is_next
    }

    fn part(&mut self, len: usize) -> &'a str {
        let (part, rest) = self.text.split_at(len);
        self.text = rest;
        part
    }

    fn string(&mut self) -> Option<String> {
        if self.peek() != b'"' {
            return None;
        }
        let mut escaped = false;
        let end = self.text.bytes().skip(1).position(|byte| {
            let ends = byte == b'"' && !escaped;
            escaped = byte == b'\\' && !escaped;
            ends
        })?;
        serde_json::from_str(self.part(end + 2)).ok()
    }

    /// A value of a recipient, as it is written. Lists and objects have no place in a letter.
    fn plain(&mut self) -> Option<String> {
        if self.peek() == b'"' {
            return self.string();
        }
        let ends = |ch: char| matches!(ch, ',' | '}' | ' ' | '\n' | '\r' | '\t');
        let len = self.text.find(ends)?;
        match self.part(len) {
            "null" => Some(String::new()),
            text if text == "true" || text == "false" || is_json_number(text) => {
                Some(text.to_owned())
            }
            _ => None,
        }
    }
}

fn is_json_number(text: &str) -> bool {
    fn digits(text: &str) -> Option<&str> {
        let rest = text.trim_start_matches(|ch: char| ch.is_ascii_digit());
        (rest.len() < text.len()).then_some(rest)
    }
    let text = text.strip_prefix('-').unwrap_or(text);
    let is_padded = text.starts_with('0') && digits(&text[1..]).is_some();
    let Some(mut rest) = digits(text).filter(|_| !is_padded) else {
        return false;
    };
    if let Some(part) = rest.strip_prefix('.') {
        let Some(after) = digits(part) else {
            return false;
        };
        rest = after;
    }
    let Some(power) = rest.strip_prefix(['e', 'E']) else {
        return rest.is_empty();
    };
    digits(power.strip_prefix(['+', '-']).unwrap_or(power)) == Some("")
}

/// A JSON list of recipients as the table the worker reads: the names of the values come
/// first, in the order they are first seen.
pub fn table_of_json(json: &str) -> Result<String, WebErrorCode> {
    const BAD: WebErrorCode = WebErrorCode::BadFrame;
    if json.len() > MAX_RECIPIENT_BYTES as usize {
        return Err(WebErrorCode::Limit);
    }
    let mut json = Json {
        text: json.trim_start_matches('\u{feff}'),
    };
    let mut keys: Vec<String> = Vec::new();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut cells = 0;
    if !json.takes(b'[') {
        return Err(BAD);
    }
    loop {
        if !json.takes(b'{') {
            return Err(BAD);
        }
        let mut record: Vec<String> = Vec::new();
        while !json.takes(b'}') {
            // Every value after the first one comes after a comma.
            if !record.is_empty() && !json.takes(b',') {
                return Err(BAD);
            }
            let key = json.string().ok_or(BAD)?;
            if !json.takes(b':') {
                return Err(BAD);
            }
            let value = json.plain().ok_or(BAD)?;
            let known = keys.iter().position(|known| *known == key);
            let at = known.unwrap_or(keys.len());
            if known.is_none() {
                // Looking for each name among very many would take too long.
                if at >= MAX_LISTED {
                    return Err(WebErrorCode::Limit);
                }
                keys.push(key);
            }
            if record.len() <= at {
                record.resize(at + 1, String::new());
            }
            record[at] = value;
        }
        cells += record.len();
        records.push(record);
        if records.len() > MAX_RECIPIENTS || cells > MAX_RECIPIENT_CELLS {
            return Err(WebErrorCode::Limit);
        }
        if json.takes(b']') {
            break;
        }
        if !json.takes(b',') {
            return Err(BAD);
        }
    }
    json.peek();
    if !json.text.is_empty() || keys.is_empty() {
        return Err(BAD);
    }
    if keys.len() * records.len() > MAX_RECIPIENT_CELLS {
        return Err(WebErrorCode::Limit);
    }
    let mut out = String::new();
    let width = keys.len();
    records.insert(0, keys);
    for record in &records {
        for at in 0..width {
            out.push_str(if at > 0 { ",\"" } else { "\"" });
            out.push_str(
                &record
                    .get(at)
                    .map_or_else(String::new, |cell| cell.replace('"', "\"\"")),
            );
            out.push('"');
        }
        out.push('\n');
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

/// What a button is like, for [`Rows::button`].
const MAIN: u8 = 1;
const OFF: u8 = 2;
/// It stays pressed, and is so now or not.
const PRESSED: u8 = 4;
const RAISED: u8 = 8;

const fn off_if(off: bool) -> u8 {
    if off {
        OFF
    } else {
        0
    }
}

const fn pressed_if(on: bool) -> u8 {
    if on {
        PRESSED
    } else {
        RAISED
    }
}

/// A text with this in the place it has for it.
#[inline(never)]
fn put(text: &str, place: &str, value: &str) -> String {
    text.replace(place, value)
}

fn count_in(text: &str, count: u32) -> String {
    put(text, "{count}", &count.to_string())
}

fn number_in(text: &str, number: u32) -> String {
    put(text, "{number}", &number.to_string())
}

/// Puts the panel together from top to bottom. Buttons, items and short fields join the row
/// before them if it is one of their kind. The launcher carries all of this for everyone, so
/// each kind of row is written out once.
struct Rows(Vec<Row>);

impl Rows {
    #[inline(never)]
    fn head(&mut self, text: &str) {
        self.0.push(Row::Head(text.to_owned()));
    }

    #[inline(never)]
    fn note(&mut self, text: &str, bad: bool) {
        let text = text.to_owned();
        self.0.push(Row::Note { text, bad });
    }

    #[inline(never)]
    fn button(&mut self, act: Act, label: &str, like: u8) {
        let button = button(act, label, None, like);
        if let Some(Row::Actions(buttons)) = self.0.last_mut() {
            buttons.push(button);
        } else {
            self.0.push(Row::Actions(vec![button]));
        }
    }

    #[inline(never)]
    fn item(&mut self, label: &str, meta: &str, pick: Option<Act>, on: bool) {
        let item = Item {
            label: label.to_owned(),
            meta: meta.to_owned(),
            pick,
            on,
            tools: Vec::new(),
        };
        if let Some(Row::Items(items)) = self.0.last_mut() {
            items.push(item);
        } else {
            self.0.push(Row::Items(vec![item]));
        }
    }

    /// A button at the end of the last item.
    #[inline(never)]
    fn tool(&mut self, act: Act, icon: Icon, label: &str, like: u8) {
        if let Some(Row::Items(items)) = self.0.last_mut() {
            if let Some(item) = items.last_mut() {
                item.tools.push(button(act, label, Some(icon), like));
            }
        }
    }

    #[inline(never)]
    fn field(&mut self, act: Act, label: &str, value: &str) {
        self.0.push(Row::Field(field(act, label, value, false)));
    }

    /// A field that shares its row with others.
    #[inline(never)]
    fn short(&mut self, act: Act, label: &str, value: &str, number: bool) {
        let field = field(act, label, value, number);
        if let Some(Row::Fields(fields)) = self.0.last_mut() {
            fields.push(field);
        } else {
            self.0.push(Row::Fields(vec![field]));
        }
    }

    fn count(&mut self, act: Act, label: &str, value: u32) {
        self.short(act, label, &value.to_string(), true);
    }

    #[inline(never)]
    fn check(&mut self, act: Act, label: &str, on: bool, off: bool) {
        let label = label.to_owned();
        self.0.push(Row::Check {
            act,
            label,
            on,
            off,
        });
    }

    #[inline(never)]
    fn pick(&mut self, act: Act, label: &str, options: Vec<String>, at: usize) {
        self.0.push(Row::Pick {
            act,
            label: label.to_owned(),
            options,
            at,
            must: false,
            off: false,
        });
    }
}

fn button(act: Act, label: &str, icon: Option<Icon>, like: u8) -> Button {
    Button {
        act,
        label: label.to_owned(),
        icon,
        main: like & MAIN != 0,
        on: (like & (PRESSED | RAISED) != 0).then_some(like & PRESSED != 0),
        off: like & OFF != 0,
    }
}

#[inline(never)]
fn field(act: Act, label: &str, value: &str, number: bool) -> Field {
    Field {
        act,
        label: label.to_owned(),
        value: value.to_owned(),
        number,
        lines: false,
        must: false,
        off: false,
        problem: None,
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
        let (text, bad) = self.note?;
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

    /// The marked area that is chosen in the panel, as its place in [`Self::marks`].
    pub fn chosen_mark(&self) -> Option<usize> {
        self.form.area.filter(|_| self.open)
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
            self.drop_marks();
        }
        self.refresh(place)
    }

    fn drop_marks(&mut self) {
        self.form.marks.clear();
        self.form.area = None;
    }

    #[inline(never)]
    fn edit(&mut self, edits: Vec<StudioEdit>) -> Vec<Effect> {
        self.note = None;
        if edits.iter().all(StudioEdit::is_within_limits) {
            self.busy = true;
            vec![Effect::Edit(edits)]
        } else {
            self.tell(|t| &t.studio_too_much)
        }
    }

    #[inline(never)]
    fn edit_one(&mut self, edit: StudioEdit) -> Vec<Effect> {
        self.edit(vec![edit])
    }

    #[inline(never)]
    fn tell(&mut self, text: Text) -> Vec<Effect> {
        self.note = Some((text, true));
        Vec::new()
    }

    /// The worker was asked for something and cannot do it.
    pub fn failed(&mut self, topic: StudioTopic, code: WebErrorCode) -> Vec<Effect> {
        if self.engine.is_none() {
            return Vec::new();
        }
        let text: Text = match (topic, code) {
            (StudioTopic::Recipients, WebErrorCode::Limit) => |t| &t.studio_list_large,
            (StudioTopic::Recipients, _) => |t| &t.studio_list_unread,
            (StudioTopic::Letters, WebErrorCode::Conflict) => |t| &t.studio_letters_unknown,
            (StudioTopic::Letters, _) => |t| &t.studio_letters_failed,
            (StudioTopic::Check(field, number), _) => {
                let drafts = &mut self.form.drafts;
                let lost = |draft: &Draft| draft.field == field && draft.number == number;
                let Some(at) = drafts.iter().position(lost) else {
                    return Vec::new();
                };
                drafts.remove(at);
                // The file would be without the text, so nothing is saved on its own.
                if std::mem::take(&mut self.form.save_waits) {
                    |t| &t.studio_save_fault
                } else {
                    |t| &t.studio_refused
                }
            }
            // The next change asks again, and what is shown stays.
            _ => return Vec::new(),
        };
        self.busy = false;
        self.tell(text);
        if topic == StudioTopic::Recipients {
            // The worker goes on with the list it had, or has none any more.
            return vec![Effect::Ask(StudioAsk::Merge)];
        }
        Vec::new()
    }

    /// The document stayed as it was, because the change was refused.
    pub fn refused(&mut self, code: WebErrorCode) {
        self.unchanged();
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

    /// A file is about to be written. While the worker still looks at a text that was typed
    /// into the form, the file would be without it: then the save waits, and
    /// [`Effect::Save`] asks for it again.
    pub fn hold_save(&mut self) -> bool {
        let is_asked = |draft: &Draft| draft.fate == Fate::Asked;
        self.form.save_waits = self.form.drafts.iter().any(is_asked);
        self.form.save_waits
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
                    self.letters_done();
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
                let form = &mut self.form;
                form.drafts.retain(|draft| draft.fate != Fate::Sent);
                // A cropped page shows something else where an area was marked.
                let moved = form
                    .view
                    .as_ref()
                    .is_some_and(|old| old.stamp != view.stamp);
                form.view = Some(view);
                if moved && !form.marks.is_empty() {
                    self.drop_marks();
                    self.tell(|t| &t.studio_marks_dropped);
                }
            }
            StudioView::Checked {
                field,
                draft: number,
                fault,
            } => {
                // An answer about a text that was typed over since says nothing.
                let Some(draft) = self.form.drafts.iter_mut().find(|draft| {
                    (draft.field, draft.number, draft.fate) == (field, number, Fate::Asked)
                }) else {
                    return Vec::new();
                };
                draft.fate = fault.map_or(Fate::Sent, Fate::Refused);
                let mut effects = Vec::new();
                if fault.is_none() {
                    let text = draft.text.clone();
                    effects = self.edit_one(StudioEdit::FieldText { field, text });
                } else if std::mem::take(&mut self.form.save_waits) {
                    self.tell(|t| &t.studio_save_fault);
                }
                if self.form.save_waits && !self.hold_save() {
                    effects.push(Effect::Save);
                }
                return effects;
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
        let table = if bytes.len() > MAX_RECIPIENT_BYTES as usize {
            Err(WebErrorCode::Limit)
        } else if ends(".json") {
            std::str::from_utf8(&bytes)
                .map_err(|_| WebErrorCode::BadFrame)
                .and_then(table_of_json)
                .map(String::into_bytes)
        } else {
            Ok(bytes)
        };
        match table {
            Ok(table) if !table.is_empty() => {
                self.busy = true;
                self.note = None;
                vec![Effect::List(ends(".tsv") || ends(".tab"), table.into())]
            }
            Err(WebErrorCode::Limit) => self.tell(|t| &t.studio_list_large),
            _ => self.tell(|t| &t.studio_list_unread),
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
        if let Act::Tab(tab) = act {
            self.tab = tab;
            self.form.drawing = false;
            self.note = None;
            return Vec::new();
        }
        match self.engine {
            Some(WebEngine::Nosos) => self.act_on_merge(act, value, place),
            Some(WebEngine::Jadawel) => self.act_on_pivot(act, value, place),
            Some(WebEngine::Shara2e7) => self.act_on_deck(act, value, place),
            Some(WebEngine::Rosoom) => self.act_on_layers(act, value, place),
            Some(WebEngine::Wathaeq) => self.act_on_pdf(act, value, place),
            None => Vec::new(),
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
        #[inline(never)]
        fn turn(part: &mut Vec<u8>, other: &mut Vec<u8>, field: u8) {
            if let Some(at) = part.iter().position(|known| *known == field) {
                part.remove(at);
            } else if part.len() < MAX_PIVOT_FIELDS {
                part.push(field);
                // It is never in both.
                other.retain(|known| *known != field);
            }
        }
        match act {
            Act::UseSelection => {
                pivot.asked = Some(place.cells);
                pivot.view = None;
                self.note = None;
                return self.refresh(place);
            }
            Act::PivotRow(field) => turn(&mut layout.rows, &mut layout.columns, field),
            Act::PivotColumn(field) => turn(&mut layout.columns, &mut layout.rows, field),
            Act::PivotFilter(field) => {
                let old = layout.filters.len();
                layout.filters.retain(|filter| filter.field != field);
                if layout.filters.len() == old && old < MAX_PIVOT_FIELDS {
                    let keep = Vec::new();
                    layout.filters.push(PivotFilter { field, keep });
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
                let by = Summary::ALL.get(index_in(value));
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
                let Some(known) = known else {
                    return Vec::new();
                };
                // To keep only some of the values that are listed would leave out the rows
                // with all those that are not.
                if !known.whole {
                    return self.tell(|t| &t.studio_values_partial);
                }
                let known = &known.values;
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
                if known.iter().all(|text| filter.keep.contains(text)) {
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
                        let source = view.source;
                        // The panel goes on with the new PivotTable.
                        let cells = GridArea {
                            sheet: source.sheet,
                            start_row: row,
                            start_col: col,
                            end_row: row,
                            end_col: col,
                        };
                        pivot.asked = Some(cells);
                        StudioEdit::PivotCreate {
                            source,
                            at: corner(cells),
                            layout,
                            rtl,
                            date,
                        }
                    }
                };
                return self.edit_one(edit);
            }
            Act::RefreshPivot => {
                if let Some(cells) = pivot.asked {
                    return self.edit_one(StudioEdit::PivotRefresh {
                        at: corner(cells),
                        rtl: place.arabic,
                        date: place.today,
                    });
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// The object of the master that is chosen.
    fn shape(&self) -> Option<&DesignShape> {
        let deck = &self.deck;
        let design = deck.view.as_ref()?.designs.get(deck.design)?;
        design.shapes.get(deck.shape?)
    }

    fn act_on_deck(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        // Most of what is done to the chosen object puts it back changed.
        let chosen = self.shape().cloned();
        let deck = &mut self.deck;
        let design = deck.design as u16;
        let shape = match act {
            Act::EditSlides => return vec![Effect::EditSlides],
            Act::Layout(index) => {
                deck.layout = index;
                None
            }
            Act::LayoutOn(all) => {
                let slides = if all {
                    place.slides.clone()
                } else {
                    place.slide.into_iter().collect()
                };
                if !slides.is_empty() {
                    let layout = deck.layout as u16;
                    return self.edit_one(StudioEdit::LayoutApply {
                        slides,
                        layout,
                        rtl: place.arabic,
                    });
                }
                None
            }
            Act::Design(_) => {
                deck.design = index_in(value);
                deck.shape = None;
                None
            }
            Act::Background => {
                if let Some(color) = color_of(value) {
                    return self.edit_one(StudioEdit::DesignBackground { design, color });
                }
                None
            }
            Act::Theme(theme) => return self.edit_one(StudioEdit::DesignColors { theme }),
            Act::AddShape(kind) => deck.view.as_ref().map(|view| {
                let [width, height] = view.size.map(|side| side.min(MAX_STUDIO_PX as u32) as i32);
                DesignShape {
                    id: 0,
                    kind,
                    name: String::new(),
                    bounds: [
                        width / 4,
                        height / 4,
                        (width / 2).max(1),
                        (height / 4).max(1),
                    ],
                    color: (!matches!(kind, DesignKind::Title | DesignKind::Body))
                        .then_some(view.accent),
                    points: if kind == DesignKind::Title { 36 } else { 18 },
                    rtl: place.arabic,
                }
            }),
            Act::Shape(index) => {
                deck.shape = Some(index).filter(|index| deck.shape != Some(*index));
                None
            }
            Act::ShapeName => chosen.map(|mut shape| {
                value.trim().clone_into(&mut shape.name);
                shape
            }),
            Act::ShapeColor => chosen.zip(color_of(value)).map(|(mut shape, color)| {
                shape.color = Some(color);
                shape
            }),
            Act::ShapeSide(side) => {
                let is_size = side > 1;
                let Some(size) = signed(value).filter(|size| !is_size || *size > 0) else {
                    return self.tell(|t| &t.studio_number_wrong);
                };
                chosen.map(|mut shape| {
                    if let Some(old) = shape.bounds.get_mut(side) {
                        *old = size;
                    }
                    shape
                })
            }
            Act::RemoveShape => {
                if let Some(DesignShape { id: shape, .. }) = chosen {
                    deck.shape = None;
                    return self.edit_one(StudioEdit::DesignRemove { design, shape });
                }
                None
            }
            _ => None,
        };
        shape.map_or_else(Vec::new, |shape| {
            self.edit_one(StudioEdit::DesignPut { design, shape })
        })
    }

    #[inline(never)]
    fn change_layer(&mut self, index: usize, change: &dyn Fn(&mut LayerView)) -> Vec<Effect> {
        let view = self.layers.view.as_ref();
        let Some((view, layer)) = view.and_then(|view| Some((view, view.layers.get(index)?)))
        else {
            return Vec::new();
        };
        let page = view.page;
        let mut layer = layer.clone();
        change(&mut layer);
        self.edit_one(StudioEdit::LayerChange {
            page,
            layer: index as u16,
            name: layer.name,
            hidden: layer.hidden,
            locked: layer.locked,
        })
    }

    fn act_on_layers(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let layers = &mut self.layers;
        let page = layers.view.as_ref().map_or(place.page, |view| view.page);
        #[inline(never)]
        fn short(text: &str) -> Option<String> {
            Some(text.trim().to_owned())
                .filter(|name| !name.is_empty() && name.len() <= MAX_LAYER_NAME_BYTES)
        }
        let edit = match act {
            Act::Layer(index) => Some(StudioEdit::LayerActive {
                page,
                layer: index as u16,
            }),
            Act::HideLayer(index) => {
                return self.change_layer(index, &|layer| layer.hidden = !layer.hidden);
            }
            Act::LockLayer(index) => {
                return self.change_layer(index, &|layer| layer.locked = !layer.locked);
            }
            Act::RenameLayer(index) => {
                layers.renaming = Some(index).filter(|index| layers.renaming != Some(*index));
                None
            }
            Act::LayerName => {
                let Some(index) = layers.renaming.take() else {
                    return Vec::new();
                };
                let Some(name) = short(value) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                return self.change_layer(index, &|layer| layer.name.clone_from(&name));
            }
            Act::NewLayer => {
                value.trim().clone_into(&mut layers.name);
                None
            }
            Act::AddLayer => {
                let Some(name) = short(&layers.name) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                layers.name.clear();
                Some(StudioEdit::LayerAdd { page, name })
            }
            Act::PoolTitle => {
                value.trim().clone_into(&mut layers.title);
                None
            }
            Act::PoolLanes => {
                let most = MAX_NEW_LANES as u32;
                layers.lanes = number(value).map_or(layers.lanes, |count| count.clamp(1, most));
                None
            }
            Act::PoolDown => {
                layers.down = !layers.down;
                None
            }
            Act::AddPool => {
                let word = if place.arabic { "المسار" } else { "Lane" };
                let lanes = (1..=layers.lanes).map(|number| format!("{word} {number}"));
                Some(StudioEdit::PoolInsert {
                    page,
                    x: 0,
                    y: 0,
                    title: layers.title.clone(),
                    lanes: lanes.collect(),
                    down: layers.down,
                    rtl: place.arabic,
                })
            }
            Act::Lane(id) => {
                layers.lane = Some(id).filter(|id| layers.lane != Some(*id));
                None
            }
            Act::LaneSize => {
                let size = number(value)
                    .filter(|size| (MIN_LANE_PX..=MAX_STUDIO_PX as u32).contains(size));
                let Some((lane, size)) = layers.lane.zip(size) else {
                    return self.tell(|t| &t.studio_number_wrong);
                };
                Some(StudioEdit::LaneSize { page, lane, size })
            }
            Act::LaneName => {
                value.trim().clone_into(&mut layers.lane_name);
                None
            }
            Act::AddLane => {
                let Some(part) = layers.lane else {
                    return Vec::new();
                };
                let Some(name) = short(&layers.lane_name) else {
                    return self.tell(|t| &t.studio_name_needed);
                };
                layers.lane_name.clear();
                Some(StudioEdit::LaneAdd { page, part, name })
            }
            Act::ArrangeBy => {
                layers.by = index_in(value);
                None
            }
            Act::ArrangeNow => {
                let by = Arrange::ALL.get(layers.by);
                by.map(|by| StudioEdit::Arrange { page, by: *by })
            }
            Act::SaveVisio => return vec![Effect::SaveVisio],
            _ => None,
        };
        edit.map_or_else(Vec::new, |edit| self.edit_one(edit))
    }

    /// Text goes into a field once the worker says that the field takes it.
    fn type_into(&mut self, field: u16, text: String) -> Vec<Effect> {
        let form = &mut self.form;
        form.typed = form.typed.wrapping_add(1);
        let draft = form.typed;
        let is_long = text.len() > MAX_FIELD_TEXT_BYTES;
        form.drafts.retain(|old| old.field != field);
        form.drafts.push(Draft {
            field,
            number: draft,
            text: text.clone(),
            fate: if is_long {
                Fate::Refused(FieldFault::TooLong)
            } else {
                Fate::Asked
            },
        });
        if is_long {
            return Vec::new();
        }
        vec![Effect::Ask(StudioAsk::Check { field, draft, text })]
    }

    fn act_on_pdf(&mut self, act: Act, value: &str, place: &Place) -> Vec<Effect> {
        let form = &mut self.form;
        let shown = match act {
            Act::Choice(field) | Act::Mark(field, _) | Act::Item(field, _) => {
                let fields = form.view.as_ref().map(|view| &view.fields);
                match fields.and_then(|fields| fields.get(usize::from(field))) {
                    Some(shown) => Some(shown),
                    None => return Vec::new(),
                }
            }
            _ => None,
        };
        match (act, shown) {
            (Act::Field(field), _) => return self.type_into(field, value.to_owned()),
            (Act::Choice(field), Some(shown)) => {
                let text = choices(shown).into_iter().nth(index_in(value));
                return self.type_into(field, text.unwrap_or_default());
            }
            (Act::Mark(field, button), Some(shown)) => {
                // A ticked box is cleared. One of several buttons stays chosen.
                let is_on = shown.on == Some(button);
                let clears = is_on && shown.kind == FieldKind::CheckBox;
                if !is_on || clears {
                    let button = (!clears).then_some(button);
                    return self.edit_one(StudioEdit::FieldMark { field, button });
                }
            }
            (Act::Item(field, item), Some(shown)) => {
                let mut items = shown.items.clone();
                if let Some(at) = items.iter().position(|other| *other == item) {
                    items.remove(at);
                } else {
                    if !shown.multiple {
                        items.clear();
                    }
                    // They stay in the order of the list.
                    let after = items.iter().position(|other| *other > item);
                    items.insert(after.unwrap_or(items.len()), item);
                }
                return self.edit_one(StudioEdit::FieldItems { field, items });
            }
            (Act::ClearForm, _) => {
                // What is still looked at goes too, and then a save need not wait for it.
                form.drafts.clear();
                let waited = std::mem::take(&mut form.save_waits);
                let mut effects = self.edit_one(StudioEdit::FormClear);
                if waited {
                    effects.push(Effect::Save);
                }
                return effects;
            }
            (Act::Edge(edge), _) => {
                let part = number(value).filter(|part| *part <= 90);
                match (form.edges.get_mut(edge), part) {
                    (Some(edge), Some(part)) => *edge = part as u16,
                    _ => return self.tell(|t| &t.studio_number_wrong),
                }
            }
            (Act::AllPages, _) => form.all = !form.all,
            (Act::Crop, _) => {
                let [left, top, right, bottom] = form.edges;
                if left + right > 90 || top + bottom > 90 {
                    return self.tell(|t| &t.studio_crop_wrong);
                }
                if form.edges == [0; 4] {
                    return self.tell(|t| &t.studio_crop_none);
                }
                let pages = if form.all {
                    place.slots.clone()
                } else {
                    place.slot.into_iter().collect()
                };
                let edges = std::mem::take(&mut form.edges).map(|part| part * 10);
                return self.edit_one(StudioEdit::PagesCrop { pages, edges });
            }
            (Act::PickPdf, _) => return vec![Effect::PickPdf],
            (Act::Draw, _) => form.drawing = !form.drawing,
            (Act::MarkFound, _) => {
                for (slot, area) in &place.found {
                    self.mark(*slot, *area);
                }
            }
            (Act::DropMarks, _) => self.drop_marks(),
            (Act::Redact, _) => {
                let areas = form.marks.clone();
                let Some(view) = form.view.as_ref().filter(|_| !areas.is_empty()) else {
                    return self.tell(|t| &t.studio_redact_none);
                };
                form.drawing = false;
                let stamp = view.stamp;
                let effects = self.edit_one(StudioEdit::Redact { stamp, areas });
                self.form.sent = !effects.is_empty();
                return effects;
            }
            (Act::AddArea, _) => {
                if let Some(slot) = place.slot {
                    // In the middle of the page, or beside the last one that was put there.
                    let mut down = 0.45;
                    let area = loop {
                        let area = unturned([0.3, down, 0.7, down + 0.1], place.turned);
                        if down > 0.85 || !form.marks.contains(&(slot, area)) {
                            break area;
                        }
                        down += 0.05;
                    };
                    self.mark(slot, area);
                    let mut marks = self.form.marks.iter();
                    self.form.area = marks.position(|mark| *mark == (slot, area));
                }
            }
            (Act::Area(index), _) => {
                form.area = Some(index).filter(|index| form.area != Some(*index));
            }
            (Act::DropArea(index), _) => {
                if index < form.marks.len() {
                    form.marks.remove(index);
                }
                form.area = None;
            }
            (Act::AreaSide(side), _) => {
                let part = typed_number(&normalize_numeric_control(value.trim()));
                let part = part.map(|part| part / 100.0);
                let chosen = form.area.and_then(|at| form.marks.get_mut(at));
                let (Some((_, area)), Some(part)) = (chosen, part) else {
                    return self.tell(|t| &t.studio_number_wrong);
                };
                let mut sides = sides_of(*area, place.turned);
                let Some(old) = sides.get_mut(side) else {
                    return Vec::new();
                };
                *old = part;
                let [left, top, width, height] = sides;
                // It is moved as it is, up to the end of the page.
                let left = left.clamp(0.0, (1.0 - width).max(0.0));
                let top = top.clamp(0.0, (1.0 - height).max(0.0));
                let new = unturned([left, top, left + width, top + height], place.turned);
                if width <= 0.0 || height <= 0.0 || new.x0 >= new.x1 || new.y0 >= new.y1 {
                    return self.tell(|t| &t.studio_number_wrong);
                }
                *area = new;
                self.note = None;
            }
            _ => {}
        }
        Vec::new()
    }

    /// Everything the panel shows below its title.
    pub fn rows(&self, place: &Place, t: &LocaleStrings) -> Vec<Row> {
        let mut rows = Rows(Vec::new());
        match self.engine {
            Some(WebEngine::Nosos) => self.merge_rows(&mut rows, t),
            Some(WebEngine::Jadawel) => self.pivot_rows(&mut rows, t),
            Some(WebEngine::Shara2e7) => self.deck_rows(&mut rows, place, t),
            Some(WebEngine::Rosoom) => self.layer_rows(&mut rows, t),
            Some(WebEngine::Wathaeq) => self.pdf_rows(&mut rows, place, t),
            None => {}
        }
        if self.busy {
            rows.note(&t.studio_working, false);
        }
        if let Some((text, bad)) = self.note {
            rows.note(text(t), bad);
        }
        rows.0
    }

    fn merge_rows(&self, rows: &mut Rows, t: &LocaleStrings) {
        let merge = &self.merge;
        let busy = off_if(self.busy);
        let is_there = merge.rows > 0;
        rows.head(&t.studio_recipients);
        if is_there {
            rows.note(&count_in(&t.studio_recipient_count, merge.rows), false);
        } else {
            rows.note(&t.studio_list_hint, false);
        }
        let main = if is_there { 0 } else { MAIN };
        rows.button(Act::PickList, &t.studio_choose_list, main | busy);

        rows.head(&t.studio_merge_fields);
        for (index, name) in merge.columns.iter().enumerate() {
            let is_used = merge.used.iter().any(|key| key.eq_ignore_ascii_case(name));
            let meta = if is_used { &*t.studio_in_letter } else { "" };
            rows.item(name, meta, None, false);
            let off = off_if(!is_key(name));
            rows.tool(Act::Insert(index), Icon::Add, &t.studio_insert_field, off);
        }
        rows.field(Act::FieldName, &t.studio_field_name, &merge.name);
        rows.button(Act::InsertNamed, &t.studio_insert_field, 0);
        let mut unknown = String::new();
        for name in &merge.used {
            if !merge.columns.is_empty() && !merge.knows(name) {
                if !unknown.is_empty() {
                    unknown.push_str(" · ");
                }
                unknown.push_str(name);
            }
        }
        if !unknown.is_empty() {
            rows.note(&put(&t.studio_fields_unknown, "{fields}", &unknown), true);
        }
        if !is_there {
            return;
        }

        rows.head(&t.studio_preview);
        let shown = number_in(&t.studio_recipient_of, merge.index + 1);
        rows.item(&count_in(&shown, merge.rows), "", None, false);
        let at_start = off_if(merge.index == 0);
        let at_end = off_if(merge.index + 1 >= merge.rows);
        rows.tool(
            Act::Step(false),
            Icon::Previous,
            &t.studio_previous,
            at_start,
        );
        rows.tool(Act::Step(true), Icon::Next, &t.studio_next, at_end);
        let pairs = merge.columns.iter().cloned();
        let pairs = pairs.zip(merge.values.clone()).collect();
        rows.0.push(Row::Pairs(pairs));

        rows.head(&t.studio_letters);
        rows.count(Act::LettersFrom, &t.studio_from, merge.range.0);
        rows.count(Act::LettersTo, &t.studio_to, merge.range.1);
        let off = MAIN | busy | off_if(!unknown.is_empty());
        rows.button(Act::MakeLetters, &t.studio_make_letters, off);
    }

    fn pivot_rows(&self, rows: &mut Rows, t: &LocaleStrings) {
        let pivot = &self.pivot;
        let layout = &pivot.layout;
        let busy = off_if(self.busy);
        rows.head(&t.studio_source);
        let Some(view) = &pivot.view else {
            return;
        };
        let is_there = view.layout.is_some();
        let source = view.source;
        let mut cells = a1_address(source.start_row, source.start_col);
        cells.push(':');
        cells.push_str(&a1_address(source.end_row, source.end_col));
        let meta = if is_there { &*t.studio_pivot_made } else { "" };
        rows.item(&cells, meta, None, false);
        rows.button(Act::UseSelection, &t.studio_use_selection, 0);
        if !view.ready {
            return rows.note(&t.studio_pivot_headings, true);
        }

        rows.head(&t.studio_fields);
        for (name, field) in view.fields.iter().zip(0u8..) {
            rows.item(&name.name, "", None, false);
            let filters = layout.filters.iter().any(|filter| filter.field == field);
            let adds = layout.values.iter().any(|(value, _)| *value == field);
            for (act, icon, label, on) in [
                (
                    Act::PivotRow(field),
                    Icon::Rows,
                    &t.studio_rows,
                    layout.rows.contains(&field),
                ),
                (
                    Act::PivotColumn(field),
                    Icon::Columns,
                    &t.studio_columns,
                    layout.columns.contains(&field),
                ),
                (
                    Act::PivotFilter(field),
                    Icon::Filter,
                    &t.studio_filter,
                    filters,
                ),
                (Act::PivotValue(field), Icon::Sum, &t.studio_values, adds),
            ] {
                rows.tool(act, icon, label, pressed_if(on));
            }
        }

        let name_in = |text: &str, field: u8| {
            let field = view.fields.get(usize::from(field));
            put(
                text,
                "{field}",
                field.map_or("", |field| field.name.as_str()),
            )
        };
        for (index, (field, by)) in layout.values.iter().enumerate() {
            let ways = names([
                &t.studio_sum,
                &t.studio_count,
                &t.studio_count_numbers,
                &t.studio_average,
                &t.studio_smallest,
                &t.studio_largest,
            ]);
            let at = Summary::ALL.iter().position(|other| other == by);
            let label = name_in(&t.studio_summed_by, *field);
            rows.pick(Act::PivotBy(index), &label, ways, at.unwrap_or(0));
        }
        for (index, filter) in layout.filters.iter().enumerate() {
            rows.head(&name_in(&t.studio_kept_of, filter.field));
            let Some(field) = view.fields.get(usize::from(filter.field)) else {
                continue;
            };
            if !field.whole {
                rows.note(&t.studio_values_partial, true);
            }
            for (at, value) in field.values.iter().enumerate() {
                let on = filter.keep.is_empty() || filter.keep.contains(value);
                let label = if value.is_empty() {
                    &t.studio_blank
                } else {
                    value
                };
                rows.check(Act::PivotKeep(index, at), label, on, !field.whole);
            }
        }

        if is_there {
            rows.button(Act::MakePivot, &t.studio_apply, MAIN | busy);
            rows.button(Act::RefreshPivot, &t.studio_refresh, busy);
        } else {
            rows.field(Act::PivotAt, &t.studio_pivot_at, &pivot.at);
            rows.button(Act::MakePivot, &t.studio_make_pivot, MAIN | busy);
        }
    }

    fn deck_rows(&self, rows: &mut Rows, place: &Place, t: &LocaleStrings) {
        let deck = &self.deck;
        if !place.can_edit {
            rows.note(&t.studio_deck_viewing, false);
            return rows.button(Act::EditSlides, &t.studio_edit_slides, MAIN);
        }
        let Some(view) = &deck.view else {
            return;
        };
        rows.head(&t.studio_slide_layout);
        for (index, name) in view.layouts.iter().enumerate() {
            rows.item(name, "", Some(Act::Layout(index)), index == deck.layout);
        }
        let none = off_if(self.busy || view.layouts.is_empty());
        let here = MAIN | none | off_if(place.slide.is_none());
        rows.button(Act::LayoutOn(false), &t.studio_this_slide, here);
        rows.button(Act::LayoutOn(true), &t.studio_all_slides, none);

        rows.head(&t.studio_theme);
        let swatches = THEMES.iter().zip(0u8..).map(|(color, theme)| {
            let name = number_in(&t.studio_theme_name, u32::from(theme) + 1);
            (Act::Theme(theme), name, *color, *color == view.accent)
        });
        rows.0.push(Row::Swatches(swatches.collect()));

        let Some(design) = view.designs.get(deck.design) else {
            return;
        };
        rows.head(&t.studio_master);
        let names = view.designs.iter().map(|design| {
            let kind = if design.master {
                &t.studio_a_master
            } else {
                &t.studio_a_layout
            };
            format!("{kind}: {}", design.name)
        });
        rows.pick(
            Act::Design(0),
            &t.studio_edited_master,
            names.collect(),
            deck.design,
        );
        rows.0.push(Row::Color {
            act: Act::Background,
            label: t.studio_background.clone(),
            value: design.background.unwrap_or([255; 3]),
        });
        for (index, shape) in design.shapes.iter().take(MAX_LISTED).enumerate() {
            let kind = kind_name(shape.kind, t);
            let name = if shape.name.is_empty() {
                kind
            } else {
                &shape.name
            };
            let is_chosen = deck.shape == Some(index);
            rows.item(name, kind, Some(Act::Shape(index)), is_chosen);
        }
        if let Some(shape) = self.shape() {
            rows.field(Act::ShapeName, &t.studio_name, &shape.name);
            for (side, value) in shape.bounds.iter().enumerate() {
                let label = side_name(side, t);
                rows.short(Act::ShapeSide(side), label, &value.to_string(), true);
            }
            if shape.kind != DesignKind::Other {
                rows.0.push(Row::Color {
                    act: Act::ShapeColor,
                    label: t.studio_color.clone(),
                    value: shape.color.unwrap_or(view.accent),
                });
            }
            rows.button(Act::RemoveShape, &t.studio_remove, 0);
        }
        rows.head(&t.studio_add_object);
        for kind in [
            DesignKind::Rectangle,
            DesignKind::Ellipse,
            DesignKind::Title,
            DesignKind::Body,
        ] {
            rows.button(Act::AddShape(kind), kind_name(kind, t), off_if(self.busy));
        }
        if view.more {
            rows.note(&t.studio_more, false);
        }
    }

    fn layer_rows(&self, rows: &mut Rows, t: &LocaleStrings) {
        let layers = &self.layers;
        let Some(view) = &layers.view else {
            return;
        };
        rows.head(&t.studio_layers_head);
        for (index, layer) in view.layers.iter().enumerate() {
            let is_active = index == usize::from(view.active);
            let items = layer.items.to_string();
            rows.item(&layer.name, &items, Some(Act::Layer(index)), is_active);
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
            rows.tool(Act::RenameLayer(index), Icon::Rename, &t.studio_rename, 0);
            rows.tool(Act::HideLayer(index), seen, seen_name, 0);
            rows.tool(Act::LockLayer(index), lock, lock_name, 0);
        }
        if let Some(layer) = layers.renaming.and_then(|at| view.layers.get(at)) {
            rows.field(Act::LayerName, &t.studio_name, &layer.name);
        }
        rows.field(Act::NewLayer, &t.studio_new_layer, &layers.name);
        rows.button(Act::AddLayer, &t.studio_add_layer, 0);

        rows.head(&t.studio_lanes);
        for pool in &view.pools {
            if !pool.name.is_empty() {
                rows.note(&pool.name, false);
            }
            for lane in &pool.lanes {
                let is_chosen = layers.lane == Some(lane.id);
                let size = lane.size.to_string();
                rows.item(&lane.name, &size, Some(Act::Lane(lane.id)), is_chosen);
            }
            let chosen = pool.lanes.iter().find(|lane| layers.lane == Some(lane.id));
            if let Some(lane) = chosen {
                // Lanes below each other differ in height, and others in width.
                let side = side_name(if pool.down { 3 } else { 2 }, t);
                rows.count(Act::LaneSize, side, lane.size);
                let name = &layers.lane_name;
                rows.short(Act::LaneName, &t.studio_new_lane, name, false);
                rows.button(Act::AddLane, &t.studio_add_lane, 0);
            }
        }
        let title = &layers.title;
        rows.short(Act::PoolTitle, &t.studio_pool_title, title, false);
        rows.count(Act::PoolLanes, &t.studio_lane_count, layers.lanes);
        rows.check(Act::PoolDown, &t.studio_pool_down, layers.down, false);
        rows.button(Act::AddPool, &t.studio_add_pool, 0);

        rows.head(&t.studio_arrange);
        let ways = names([
            &t.studio_top_down,
            &t.studio_left_right,
            &t.studio_right_left,
            &t.studio_tree,
            &t.studio_organization,
            &t.studio_circle,
            &t.studio_organic,
            &t.studio_mind_map,
            &t.studio_compact,
        ]);
        rows.pick(Act::ArrangeBy, &t.studio_arrange_as, ways, layers.by);
        let main = MAIN | off_if(self.busy);
        rows.button(Act::ArrangeNow, &t.studio_arrange_now, main);
        rows.button(Act::SaveVisio, &t.studio_save_visio, 0);
        if view.more {
            rows.note(&t.studio_more, false);
        }
    }

    fn pdf_rows(&self, rows: &mut Rows, place: &Place, t: &LocaleStrings) {
        let tab = |number: u8, label: &str| {
            let like = pressed_if(number == self.tab);
            button(Act::Tab(number), label, None, like)
        };
        rows.0.push(Row::Tabs(vec![
            tab(0, &t.studio_form),
            tab(1, &t.studio_pages),
            tab(2, &t.studio_redact),
        ]));
        if !place.can_edit {
            rows.note(&t.studio_locked, true);
        }
        let off = off_if(self.busy || !place.can_edit);
        match self.tab {
            0 => self.form_rows(rows, place, t),
            1 => {
                rows.head(&t.studio_crop);
                rows.note(&t.studio_crop_hint, false);
                let sides = [
                    &t.studio_left,
                    &t.studio_top,
                    &t.studio_right,
                    &t.studio_bottom,
                ];
                for (edge, label) in sides.iter().enumerate() {
                    let part = self.form.edges[edge];
                    rows.count(Act::Edge(edge), label, part.into());
                }
                rows.check(Act::AllPages, &t.studio_all_pages, self.form.all, false);
                rows.button(Act::Crop, &t.studio_crop, MAIN | off);
                rows.head(&t.studio_add_pdf);
                rows.note(&t.studio_add_pdf_hint, false);
                rows.button(Act::PickPdf, &t.studio_choose_pdf, off);
            }
            _ => self.redact_rows(rows, off, place, t),
        }
    }

    fn redact_rows(&self, rows: &mut Rows, off: u8, place: &Place, t: &LocaleStrings) {
        let form = &self.form;
        rows.note(&t.studio_redact_hint, false);
        let draws = pressed_if(form.drawing) | off;
        rows.button(Act::Draw, &t.studio_mark_area, draws);
        let none = off | off_if(place.slot.is_none());
        rows.button(Act::AddArea, &t.studio_add_area, none);
        let none = off | off_if(place.found.is_empty());
        rows.button(Act::MarkFound, &t.studio_mark_found, none);
        let count = form.marks.len();
        rows.note(&count_in(&t.studio_marks, count as u32), false);
        // Those on the page that is shown, which is where the hand draws them too.
        let here = form.marks.iter().enumerate();
        let here = here.filter(|(_, (slot, _))| Some(*slot) == place.slot);
        for ((index, _), number) in here.take(MAX_LISTED).zip(1..) {
            let name = number_in(&t.studio_area_number, number);
            let is_chosen = form.area == Some(index);
            rows.item(&name, "", Some(Act::Area(index)), is_chosen);
            rows.tool(Act::DropArea(index), Icon::Remove, &t.studio_remove, off);
        }
        let chosen = form.area.and_then(|at| form.marks.get(at));
        if let Some((_, area)) = chosen.filter(|(slot, _)| Some(*slot) == place.slot) {
            rows.note(&t.studio_area_hint, false);
            let sides = sides_of(*area, place.turned);
            for (side, part) in sides.iter().enumerate() {
                let label = side_name(side, t);
                rows.short(Act::AreaSide(side), label, &percent(*part), true);
            }
        }
        let none = off_if(count == 0);
        rows.button(Act::Redact, &t.studio_redact_now, MAIN | off | none);
        rows.button(Act::DropMarks, &t.studio_drop_marks, none);
    }

    fn form_rows(&self, rows: &mut Rows, place: &Place, t: &LocaleStrings) {
        let Some(view) = &self.form.view else {
            return;
        };
        if view.adobe_only {
            rows.note(&t.studio_adobe_only, true);
        }
        if view.fields.is_empty() {
            return rows.note(&t.studio_no_fields, false);
        }
        if view.missing > 0 {
            rows.note(&count_in(&t.studio_missing, view.missing), true);
        } else {
            rows.note(&t.studio_none_missing, false);
        }
        for (shown, index) in view.fields.iter().zip(0u16..) {
            let label = if shown.label.is_empty() {
                number_in(&t.studio_field_number, u32::from(index) + 1)
            } else {
                shown.label.clone()
            };
            let off = shown.read_only || !place.can_edit;
            let draft = self.form.drafts.iter().find(|draft| draft.field == index);
            let text = draft.map_or(&shown.text, |draft| &draft.text);
            match shown.kind {
                FieldKind::Combo if !shown.options.is_empty() => {
                    let options = choices(shown);
                    rows.0.push(Row::Pick {
                        act: Act::Choice(index),
                        label,
                        at: options.iter().position(|o| o == text).unwrap_or(0),
                        options,
                        must: shown.required,
                        off,
                    });
                }
                FieldKind::Text | FieldKind::Combo => {
                    let fault = draft.and_then(|draft| match draft.fate {
                        Fate::Refused(fault) => Some(fault),
                        _ => None,
                    });
                    rows.0.push(Row::Field(Field {
                        lines: shown.multiline,
                        must: shown.required,
                        off,
                        problem: fault.map(|fault| fault_text(fault, t).clone()),
                        ..field(Act::Field(index), &label, text, false)
                    }));
                }
                FieldKind::CheckBox | FieldKind::Radio => {
                    let several = shown.options.len() > 1;
                    if several {
                        rows.head(&label);
                    }
                    for button in 0..shown.options.len() as u16 {
                        let on = shown.on == Some(button);
                        let name = if several {
                            format!("{label} {}", button + 1)
                        } else {
                            label.clone()
                        };
                        rows.check(Act::Mark(index, button), &name, on, off);
                    }
                }
                FieldKind::List => {
                    rows.head(&label);
                    for (option, item) in shown.options.iter().zip(0u16..) {
                        let on = shown.items.contains(&item);
                        rows.check(Act::Item(index, item), option, on, off);
                    }
                }
            }
        }
        if view.more {
            rows.note(&t.studio_more_fields, false);
        }
        let off = off_if(self.busy || !place.can_edit);
        rows.button(Act::ClearForm, &t.studio_clear_form, off);
    }

    /// Whether the panel is about the part of the document that [`Place::page`] names.
    pub fn is_behind(&self, place: &Place) -> bool {
        let shown = self.layers.view.as_ref();
        self.open && shown.is_some_and(|view| view.page != place.page)
    }
}

impl Merge {
    /// Whether the list has something for this field. The writer finds a column whichever
    /// way its name is written, and puts a greeting and an address together itself.
    fn knows(&self, key: &str) -> bool {
        let has = |name: &str| {
            let mut columns = self.columns.iter();
            columns.any(|column| column.eq_ignore_ascii_case(name))
        };
        match key {
            "NososAddress" => true,
            "NososGreeting" => ["name", "full name", "الاسم", "اسم"].into_iter().any(has),
            _ => has(key),
        }
    }
}

/// The choice of a list, which tells its place.
fn index_in(value: &str) -> usize {
    value.parse().unwrap_or(0)
}

#[inline(never)]
fn names<const N: usize>(names: [&String; N]) -> Vec<String> {
    names.into_iter().cloned().collect()
}

/// Where an area starts and its size, as parts of the page the way it is seen.
fn sides_of(area: SlotRect, turned: u16) -> [f64; 4] {
    let (x0, y0, x1, y1) = area.rotated_unit(turned);
    [x0, y0, x1 - x0, y1 - y0]
}

/// A part of a page in per cent, with one decimal if it needs one.
fn percent(part: f64) -> String {
    let tenths = (part * 1000.0).round() as u32;
    let (whole, rest) = (tenths / 10, tenths % 10);
    if rest == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{rest}")
    }
}

fn side_name(side: usize, t: &LocaleStrings) -> &String {
    match side {
        0 => &t.studio_left,
        1 => &t.studio_top,
        2 => &t.studio_width,
        _ => &t.studio_height,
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
