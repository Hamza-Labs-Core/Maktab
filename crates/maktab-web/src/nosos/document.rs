//! Editing a Nosos document on its page, without I/O.
//!
//! The engine owns the document and draws it, always. The shell keeps the paragraph the
//! caret is in, in an input element nobody sees: it catches keys, input methods and
//! screen readers. Plain typing in that paragraph is known here before the engine
//! answers. Everything else, such as an arrow key, a press of the pointer or a change
//! over several paragraphs, is the engine's to decide: what is typed meanwhile is held
//! and done in its order afterwards. This state machine decides what to ask the engine
//! and what the input element holds. It holds no DOM handle.
//!
//! Where things are belongs to one revision. An answer that arrives while edits are
//! still on their way, or while an input method composes, says only where the caret was
//! drawn. The logical position is kept and asked for again once the engine has caught
//! up, also after a worker restart.

use crate::commands::shortcut_key;
use crate::graphemes::{diff_edit, floor_boundary, word_around, GraphemeIndex, Snap};
use crate::overlay::{is_rtl_text, Outcome, Reconciler};
use crate::supervisor::MAX_UNDRAWN_EDITS;
use maktab_protocol::web::frame::{
    marks, Caret, CaretAsk, CaretView, CellAt, Command, DocEdit, FormatPatch, MarkRun, Motion,
    ParagraphFormat, ParagraphLook, Point, SpanChange, SpanEdit, TextEdit, Trail, Typed, Unit,
    MAX_LIST_LEVEL, MAX_PARAGRAPH_BYTES, MAX_TYPED_RUN_BYTES,
};
use maktab_protocol::web::patch::{Affinity, Selection, TextPoint};
use maktab_protocol::web::WebErrorCode;
use std::collections::VecDeque;
use unicode_segmentation::UnicodeSegmentation;

/// What the shell asks of the engine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Intent {
    Ask(CaretAsk),
    Edit(Command),
}

/// Keys the document handles itself. Everything else is native text input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Enter,
    Backspace,
    Delete,
    Bold,
    Italic,
    Underline,
    /// Take away all formatting of characters.
    Clear,
    Undo,
    Redo,
    /// Tab: one list level deeper.
    Indent,
    /// Shift+Tab: one list level up.
    Outdent,
    /// Set every selected paragraph. A kind of list that all of them have goes again.
    Paragraph(ParagraphFormat),
}

/// How a press of the pointer goes with the selection there is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reach {
    /// It starts a new one.
    New,
    /// It moves the end of it, with Shift.
    Extend,
    /// The pointer moves with its button down.
    Drag,
}

/// Something a person did that waits for the engine.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Held {
    Key(Key),
    Text(String),
    /// Text that was typed as one word: composed by an input method, or letters that came one
    /// by one. What is typed right behind it goes on with it, as behind a letter.
    Composed(String),
    Move(Motion, bool),
    Press(Point, Unit, Reach),
    All,
    /// Take away what is selected, or else the word back or on from the caret.
    Word(bool),
    /// The second half of it: the word is selected now, if there is one.
    Erase(bool),
    /// A word put in place of one that stands there, by an input method or a dictionary.
    Swap(Swap),
    /// Take what is selected to the clipboard, under this number. With `true` it is
    /// deleted then.
    Copy(bool, u32),
    /// Paste what was copied before it, or this if nothing was: the clipboard had it then.
    Paste(String),
    /// Put in the kept draft. Until then it stays where it is seen.
    Draft,
}

/// Text in place of a stretch beside the caret, which something still waits before.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Swap {
    cell: Option<CellAt>,
    block: u32,
    /// The paragraph up to the end of what is replaced, as it was then.
    head: String,
    /// Byte the replaced stretch starts at.
    start: u32,
    text: String,
    /// It is not in the document in any other form, as what somebody composed: it is kept
    /// when it cannot go in.
    composed: bool,
}

/// Whether it is a word an input method composed, or a letter.
fn is_typed(what: &Held) -> bool {
    match what {
        Held::Composed(_) => true,
        Held::Text(text) => {
            let mut letters = text.graphemes(true);
            letters.next().is_some() && letters.next().is_none() && !text.contains(['\n', '\r'])
        }
        _ => false,
    }
}

/// Most that is held at once. More is typed only where nobody looks at the page.
const MAX_HELD: usize = 1024;

/// Edits given to the engine ahead of its answers. What is typed beyond that waits here:
/// the queue to the engine is bounded and refuses what does not fit, and a refused letter
/// would be a lost one.
/// It is few, so that letters which wait can go together, a word at a time.
pub const MAX_AHEAD: u32 = 8;

/// Where a key press brings the caret, if it is one that moves it.
pub fn motion_of(key: &str, command: bool, option: bool, mac: bool) -> Option<Motion> {
    let word = if mac { option } else { command };
    let far = command && mac;
    Some(match key {
        "ArrowLeft" if far => Motion::LineLeft,
        "ArrowRight" if far => Motion::LineRight,
        "ArrowUp" if far => Motion::Start,
        "ArrowDown" if far => Motion::End,
        "ArrowLeft" if word => Motion::WordLeft,
        "ArrowRight" if word => Motion::WordRight,
        "ArrowLeft" => Motion::Left,
        "ArrowRight" => Motion::Right,
        "ArrowUp" => Motion::Up,
        "ArrowDown" => Motion::Down,
        "PageUp" => Motion::PageUp,
        "PageDown" => Motion::PageDown,
        "Home" if command => Motion::Start,
        "End" if command => Motion::End,
        "Home" => Motion::LineStart,
        "End" => Motion::LineEnd,
        _ => return None,
    })
}

/// The key a key press is for the document, if any. Shortcut letters are read
/// through [`shortcut_key`], so they work under an Arabic layout too.
pub fn key_of(key: &str, code: &str, command: bool, shift: bool) -> Option<Key> {
    if command {
        return match (shortcut_key(key, code).to_ascii_lowercase().as_str(), shift) {
            ("b", false) => Some(Key::Bold),
            ("i", false) => Some(Key::Italic),
            ("u", false) => Some(Key::Underline),
            ("z", false) => Some(Key::Undo),
            ("z", true) | ("y", false) => Some(Key::Redo),
            _ => None,
        };
    }
    match (key, shift) {
        ("Enter", _) => Some(Key::Enter),
        ("Backspace", false) => Some(Key::Backspace),
        ("Delete", false) => Some(Key::Delete),
        ("Tab", false) => Some(Key::Indent),
        ("Tab", true) => Some(Key::Outdent),
        _ => None,
    }
}

/// A pause longer than this ends a typing run: the next character is a new undo step.
pub const RUN_PAUSE_MS: u64 = 1_000;

/// Characters typed one after the other, which undo takes back together.
#[derive(Clone, Copy, Debug)]
struct TypingRun {
    block: u32,
    /// Byte after the last character typed.
    end: u32,
    at: u64,
    /// The last character typed was a space: the next word starts a new step.
    space: bool,
}

/// Bold, italic or underline switched at a caret with no word to format. The text
/// typed there next takes it, as in Word, until the caret goes elsewhere.
#[derive(Clone, Copy, Debug)]
struct Pending {
    block: u32,
    /// Byte the next character goes in at.
    at: u32,
    patch: FormatPatch,
}

/// Something the user is told.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    /// The text changed under a composition. The typed draft waits for review.
    Conflict,
    /// The paragraph is too long to edit in place.
    TooLong,
    /// The engine refused an edit and left the document as it was.
    Rejected,
    /// Text over a whole table is not replaced.
    OverTable,
    /// The selected paragraphs cannot be set this way, and none of them was.
    Unset,
    /// The selected paragraphs are set to this now.
    Paragraph(ParagraphFormat),
    /// A character format, one of [`marks`], was switched on or off.
    Format { mark: u8, on: bool },
    /// Bold, italic and underline were all taken off.
    Cleared,
    /// The paragraph is at this list level now, or out of its list.
    List(Option<u8>),
    /// An edit was refused, and with it what was typed behind it. That waits for review.
    Untaken,
    /// The clipboard did not take the selected text. Nothing was deleted.
    Uncopied,
    /// Edits a stopped worker left behind wait for a decision, and what is typed now for them.
    Waiting,
    /// More waits for the engine than is held. What was done last is left out.
    Full,
}

/// The outcome of one event.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Step {
    pub intents: Vec<Intent>,
    /// The key was consumed: the browser's default action is prevented.
    pub handled: bool,
    /// The surface no longer shows the document state and is drawn again.
    pub render: bool,
    pub notice: Option<Notice>,
}

impl Step {
    fn handled() -> Self {
        Self {
            handled: true,
            ..Self::default()
        }
    }

    fn render() -> Self {
        Self {
            render: true,
            ..Self::default()
        }
    }
}

/// What the input surface shows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Surface {
    pub block: u32,
    pub text: String,
    pub rtl: bool,
    /// The cell the paragraph is in.
    pub cell: Option<CellAt>,
    /// UTF-16 units of the number or bullet `text` starts with, which is not text.
    pub mark: u32,
    /// Left, top, width and height of the paragraph, in document pixels.
    pub bounds: [i32; 4],
    /// Left, top, width and height of the caret, in document pixels.
    pub caret: [i32; 4],
    /// Selection start and end in UTF-16 units of `text`.
    pub select: (u32, u32),
    /// The selection ends at its start.
    pub backward: bool,
    /// The paragraph is not known right now, so typing waits.
    pub read_only: bool,
    /// Blocks in the document.
    pub blocks: u32,
}

/// One document being edited in place.
#[derive(Clone, Debug, Default)]
pub struct RichDocument {
    /// Last caret the engine placed. Its geometry may trail the text by one edit.
    window: Option<Caret>,
    /// Where the selection is drawn.
    rects: Vec<[i32; 4]>,
    /// The cell of a table the paragraph is in. Its blocks are the cell's then.
    cell: Option<CellAt>,
    /// Where the selection starts, also in another paragraph. It ends at `wanted`.
    anchor: Option<TextPoint>,
    /// The marks all of a selection over several paragraphs has.
    common: u8,
    /// How the selected paragraphs are set, as the engine said last.
    look: ParagraphLook,
    /// The last edit sets paragraphs.
    sets: bool,
    /// What the pointer took when it went down. A drag never selects less.
    base: Option<Selection>,
    trail: Trail,
    /// Number of the last question to the engine, and whether its answer is out.
    ask: u32,
    asking: bool,
    /// What was done that the answer says the next place of the caret for. A worker that stops
    /// before it answers is asked again.
    moving: Option<Held>,
    /// Tab was pressed. In the last cell the answer is that same cell.
    tabbed: bool,
    /// What a person did since, in order.
    held: VecDeque<Held>,
    /// The caret after each edit on its way.
    typing: VecDeque<TextPoint>,
    /// The caret is drawn beside the letter before it, as after typing.
    beside: bool,
    /// The page shows the unfinished word of a composition.
    drafted: bool,
    /// A composition began before the paragraph was known.
    early: bool,
    /// The last edit replaced text over several paragraphs.
    over: bool,
    /// The paragraph as the surface holds it, with every committed edit applied.
    text: String,
    block: u32,
    select: (u32, u32),
    reconciler: Reconciler,
    /// Changes whenever the paragraph under the surface does.
    epoch: u32,
    /// Edits sent and not yet acknowledged.
    unacked: u32,
    /// How many of them go up to the last one that can move text. The ones behind it only
    /// change how text looks.
    unsettled: u32,
    /// The paragraph is unknown until the next caret arrives.
    settling: bool,
    /// The worker is restarting.
    suspended: bool,
    /// The worker is not started again by itself: nothing that waits gets its turn.
    stopped: bool,
    /// Where the caret should be, as a logical position.
    wanted: Option<TextPoint>,
    /// Last position the engine confirmed.
    stable: Option<TextPoint>,
    /// After joining paragraphs: bytes of the joined one, counted from the end.
    join_tail: Option<u32>,
    /// Direction to keep looking in when a block cannot hold a caret.
    seek: i8,
    /// A composition that could not be applied, kept for the user to review.
    draft: Option<String>,
    /// Blocks in the document, as of the last caret and the edits since.
    blocks: u32,
    /// Formatting of the paragraph, as of the last caret and the edits since.
    runs: Vec<MarkRun>,
    /// List level of the paragraph, when it is a list item.
    list: Option<u8>,
    /// The typing run the next character may join.
    run: Option<TypingRun>,
    /// The same after a letter in place of a selection, when only the engine knows where it
    /// ended. With `true` it was a space.
    opens: Option<bool>,
    /// Formatting switched at the caret for the text typed next.
    pending: Option<Pending>,
    /// Milliseconds of the clock the shell last passed in.
    now: u64,
    /// Whether the next change of the surface is made with nothing selected, when that is
    /// known. Otherwise the last selection says it.
    erasing: Option<bool>,
    /// An edit was taken back or done again, or made where only the engine knows what
    /// comes of it. The engine says where that was.
    undone: bool,
    /// What the engine was to say about an edit that a worker stopped on. It is asked once the
    /// edit was sent again and is in.
    lost: Option<Lost>,
    /// What is selected as the next edit is made. Taking that back selects it again.
    picked: Option<Selection>,
    /// Edits of a stopped worker wait for a decision. Until then no other can go.
    blocked: bool,
    /// What is selected is on its way to the clipboard. With `true` it is deleted then.
    taking: Option<bool>,
    /// Number of the copy that is, or was last, on its way there, and of the last one asked for.
    takes: u32,
    copies: u32,
    /// What the copies that still wait have put there.
    clip: Option<String>,
    /// The caret is where it cannot be shown, in a paragraph that is too long. It is drawn
    /// nowhere, and what is typed is kept beside the document until it goes elsewhere.
    barred: bool,
    /// The kept text was put in again. Refused once more, it is kept once more.
    again: bool,
    /// What goes in now are letters of one word that waited together.
    spelled: bool,
    /// What goes in now is what an input method composed.
    composed: bool,
    /// The input element with the word that ended as the focus left it.
    left: Option<String>,
    /// The same, once the word is kept beside a document that is not edited here. Some
    /// browsers tell of its end later. With it is all that was kept of it so far.
    late: Option<(String, String)>,
    /// Answers since the caret was asked for, while many edits are on their way.
    unshown: u32,
}

/// An edit that was on its way when the worker stopped, and where the caret goes after it.
#[derive(Clone, Copy, Debug)]
struct Lost {
    undone: bool,
    join_tail: Option<u32>,
    /// It is on its way again.
    sent: bool,
}

/// A format patch with one of bold, italic or underline set, or left alone.
fn with_mark(mut patch: FormatPatch, mark: u8, on: Option<bool>) -> FormatPatch {
    match mark {
        marks::BOLD => patch.bold = on,
        marks::ITALIC => patch.italic = on,
        marks::UNDERLINE => patch.underline = on,
        _ => {}
    }
    patch
}

/// Marks as they are after a patch.
fn overlay(mut shown: u8, patch: FormatPatch) -> u8 {
    for (bit, value) in [
        (marks::BOLD, patch.bold),
        (marks::ITALIC, patch.italic),
        (marks::UNDERLINE, patch.underline),
    ] {
        match value {
            Some(true) => shown |= bit,
            Some(false) => shown &= !bit,
            None => {}
        }
    }
    shown
}

fn downstream(block: u32, byte: u32) -> TextPoint {
    TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    }
}

fn bytes_of(text: &str) -> u32 {
    u32::try_from(text.len()).unwrap_or(u32::MAX)
}

/// Take bytes off the end of a text, as far as it has them.
fn shorten(text: &mut String, bytes: u32) {
    let left = text.len().saturating_sub(bytes as usize);
    text.truncate(floor_boundary(text, left));
}

/// An edit without the cell it is in and what was selected.
fn bare(mut command: &Command) -> &Command {
    while let Command::Within(_, inside) | Command::Over(_, inside) = command {
        command = inside;
    }
    command
}

fn is_space(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// Whether these edits only take something back, or do it again.
pub fn only_history(commands: &[Command]) -> bool {
    let history = |command| matches!(bare(command), Command::Doc(DocEdit::Undo | DocEdit::Redo));
    !commands.is_empty() && commands.iter().all(history)
}

/// Whether an edit leaves all text where it was, so that places from before it are the same
/// ones without it. New bullets and numbers count only once the engine tells of them.
fn only_look(command: &Command) -> bool {
    use SpanChange::{Clear, Format, Paragraph};
    match bare(command) {
        Command::Doc(DocEdit::Format { .. }) => true,
        Command::Span(edit) => matches!(edit.change, Format(_) | Clear | Paragraph(_)),
        _ => false,
    }
}

/// Whether the first of these edits goes on with a long text whose start is in already.
fn goes_on(commands: &[Command]) -> bool {
    commands.first().is_some_and(|command| {
        matches!(
            bare(command),
            Command::Span(SpanEdit {
                change: SpanChange::More(_),
                ..
            })
        )
    })
}

/// The text somebody typed in these edits, without what they took away again themselves.
fn typed_in(commands: &[Command]) -> String {
    let mut text = String::new();
    // Where the next letter is if it goes on from the last one.
    let mut end = None;
    for command in commands {
        match bare(command) {
            Command::Text(edit) | Command::Type(Typed { edit, .. }) => {
                if end == Some((edit.block, edit.end)) {
                    shorten(&mut text, edit.end.saturating_sub(edit.start));
                }
                text.push_str(&edit.text);
                end = Some((edit.block, edit.start.saturating_add(bytes_of(&edit.text))));
            }
            Command::Doc(DocEdit::Erase {
                block,
                start,
                end: last,
            }) if end == Some((*block, *last)) => {
                shorten(&mut text, last.saturating_sub(*start));
                end = Some((*block, *start));
            }
            Command::Doc(DocEdit::Split { block, .. }) => {
                text.push('\n');
                end = Some((block.saturating_add(1), 0));
            }
            Command::Span(SpanEdit {
                change: SpanChange::Replace(part) | SpanChange::More(part),
                ..
            }) => {
                text.push_str(part);
                end = None;
            }
            _ => {}
        }
    }
    text
}

fn end_of(block: u32) -> TextPoint {
    TextPoint {
        block,
        byte: u32::MAX,
        affinity: Affinity::Upstream,
    }
}

impl RichDocument {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the document. Nothing of it stays behind.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_composing(&self) -> bool {
        self.reconciler.is_composing()
    }

    /// The engine can be asked something else. A question ends the picture of a word that is
    /// not finished.
    pub fn answers(&self) -> bool {
        !self.suspended && !self.is_composing()
    }

    /// True while edits are on their way or the paragraph is being looked up.
    pub fn is_busy(&self) -> bool {
        self.unacked > 0
            || self.settling
            || self.suspended
            || self.asking
            || self.taking.is_some()
            || !self.held.is_empty()
    }

    /// Something typed or changed is not in the engine's document yet, or was refused and is
    /// kept beside it. A caret on its way is not such a thing.
    pub fn is_loose(&self) -> bool {
        let moves = |what: &Held| matches!(what, Held::Move(..) | Held::Press(..) | Held::All);
        self.unacked > 0
            || self.draft.is_some()
            || self.is_composing()
            || !self.held.iter().all(moves)
    }

    /// Number of the last question to the engine.
    pub fn asked(&self) -> u32 {
        self.ask
    }

    /// The number or bullet the paragraph starts with. The input element is without it.
    pub fn mark(&self) -> &str {
        self.text
            .get(..self.marker_end() as usize)
            .unwrap_or_default()
    }

    pub fn cell(&self) -> Option<CellAt> {
        self.cell
    }

    /// The paragraph as the input element holds it, with its number or bullet.
    pub fn held_text(&self) -> &str {
        &self.text
    }

    /// Where the caret is drawn, in document pixels.
    pub fn caret(&self) -> Option<[i32; 4]> {
        self.window.as_ref().map(|window| window.caret)
    }

    /// Something is selected.
    pub fn is_wide(&self) -> bool {
        self.anchor.is_some()
    }

    /// Where the selection is drawn, in document pixels.
    pub fn rects(&self) -> &[[i32; 4]] {
        &self.rects
    }

    /// The selection when it goes over more than the paragraph in the input element.
    pub fn wide(&self) -> Option<Selection> {
        match (self.anchor, self.wanted) {
            (Some(anchor), Some(focus)) if anchor.block != focus.block => {
                Some(Selection { anchor, focus })
            }
            _ => None,
        }
    }

    pub fn draft(&self) -> Option<&str> {
        self.draft.as_deref()
    }

    pub fn wanted(&self) -> Option<TextPoint> {
        self.wanted
    }

    /// The list level of the paragraph, when it is a list item.
    pub fn list(&self) -> Option<u8> {
        self.list
    }

    /// How the selected paragraphs are set.
    pub fn paragraph_look(&self) -> ParagraphLook {
        self.look
    }

    /// The time now, in milliseconds. A pause ends a typing run.
    pub fn tick(&mut self, now_ms: u64) {
        self.now = now_ms;
    }

    /// The browser is about to change the surface. `nothing` when nothing is selected
    /// then: what it deletes is beside the caret, a letter with Backspace, a word with Ctrl.
    pub fn before_input(&mut self, nothing: bool) {
        self.erasing = Some(nothing);
    }

    /// The caret moved without an edit, by arrow key or pointer: typing after it
    /// starts a new undo step.
    pub fn moved(&mut self) {
        self.break_run();
    }

    /// End the typing run, and with it any formatting waiting for the next text.
    fn break_run(&mut self) {
        self.run = None;
        self.opens = None;
        self.pending = None;
    }

    /// The input element has this selection now. One that nothing here made comes from
    /// the browser, such as from a screen reader: it is the selection then.
    fn adopt(&mut self, select: (u32, u32)) {
        // Behind something that still waits, a selection of the old text means nothing.
        // Without a caret there is none, and a press that is on its way stays.
        if select == self.select
            || self.window.is_none()
            || self.settling
            || self.barred
            || self.taking.is_some()
            || !self.held.is_empty()
        {
            return;
        }
        if self.moving.take().is_some() {
            // It is newer than the place the engine was asked for. That answer comes late.
            self.ask = self.ask.wrapping_add(1);
            self.asking = false;
            self.tabbed = false;
        }
        self.select = select;
        let (start, end) = self.bytes(select.0, select.1);
        self.wanted = Some(downstream(self.block, end));
        self.anchor = (start != end).then(|| downstream(self.block, start));
        self.beside = false;
        self.trail = Trail::default();
        self.rects.clear();
        self.break_run();
    }

    /// Put the caret at a place in the body of the document.
    pub fn place(&mut self, point: TextPoint) -> Step {
        if self.is_composing() {
            return Step::default();
        }
        self.wanted = Some(point);
        self.moving = None;
        self.cell = None;
        self.anchor = None;
        self.beside = false;
        self.undone = false;
        self.lost = None;
        self.seek = 0;
        self.join_tail = None;
        self.break_run();
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// Focus came without a pointer. A caret that is there stays; otherwise the first
    /// paragraph takes it.
    pub fn enter(&mut self) -> Step {
        if self.window.is_some() || self.wanted.is_some() || self.moving.is_some() {
            return Step::default();
        }
        let step = self.place(downstream(0, 0));
        self.seek = 1;
        step
    }

    /// The browser moved the selection of the input element.
    pub fn selected(&mut self, select: (u32, u32)) -> Step {
        let known = self.is_composing() || !self.can_edit() || self.wide().is_some();
        if known || self.taking.is_some() || !self.held.is_empty() || select == self.select {
            return Step::default();
        }
        self.adopt(select);
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// Where the selection starts and ends in the text.
    fn ends(&self) -> ((u32, u32), (u32, u32)) {
        if let Some(wide) = self.wide() {
            let (a, b) = (wide.anchor, wide.focus);
            let (a, b) = ((a.block, a.byte), (b.block, b.byte));
            return (a.min(b), a.max(b));
        }
        let (start, end) = self.bytes(self.select.0, self.select.1);
        ((self.block, start), (self.block, end))
    }

    /// Whether the input element can take text by itself: it has all that is selected,
    /// and nothing waits before it.
    pub fn takes_text(&self) -> bool {
        self.can_edit() && !self.waits() && self.wide().is_none()
    }

    /// Whether the engine does an edit from one byte to another in its own way, so that
    /// only it knows what is there afterwards.
    fn own_way(&self, start: u32, end: u32) -> bool {
        let mut from = 0;
        self.runs.iter().any(|run| {
            let low = std::mem::replace(&mut from, run.end);
            let touched = if start == end {
                low < start && start < run.end
            } else {
                low < end && start < run.end
            };
            run.marks & marks::OBJECT != 0 && touched
        })
    }

    /// Whether the paragraph has text that the engine edits in its own way anywhere.
    fn special(&self) -> bool {
        let special = marks::OBJECT | marks::FIELD;
        self.runs.iter().any(|run| run.marks & special != 0)
    }

    /// The engine has to say what became of the edit made now, and where the caret is.
    /// What is typed meanwhile waits for it.
    fn unsure(&mut self) {
        self.settling = true;
        self.undone = true;
        self.join_tail = None;
        self.break_run();
    }

    /// Bytes of the list marker the reader drew at the start of the paragraph.
    fn marker_end(&self) -> u32 {
        self.runs
            .iter()
            .take_while(|run| run.marks & marks::MARKER != 0)
            .last()
            .map_or(0, |run| run.end)
    }

    /// The marks bold, italic and underline have over a byte range. A collapsed range
    /// takes them from the character before it, as typing would, or the first
    /// character of the paragraph. A list marker is not text and does not count.
    fn marks_in(&self, start: u32, end: u32) -> u8 {
        let shown = marks::BOLD | marks::ITALIC | marks::UNDERLINE;
        let marker = self.marker_end();
        let (start, end) = if start == end {
            let at = if start > marker { start - 1 } else { marker };
            (at, at.saturating_add(1))
        } else {
            (start.max(marker), end)
        };
        let mut from = 0;
        let mut all: Option<u8> = None;
        for run in &self.runs {
            let (low, high) = (from, run.end);
            from = run.end;
            if run.marks & marks::MARKER != 0 || high <= start || low >= end {
                continue;
            }
            all = Some(all.map_or(run.marks, |all| all & run.marks));
        }
        all.unwrap_or(0) & shown
    }

    /// The marks of the selection, in UTF-16 units: what the toolbar shows as pressed.
    pub fn marks(&self, select: (u32, u32)) -> u8 {
        if select == self.select && self.wide().is_some() {
            return self.common & !marks::MARKER;
        }
        let (start, end) = self.bytes(select.0, select.1);
        let shown = self.marks_in(start, end);
        match self.pending {
            Some(pending) if start == end && self.waits_at(start) => overlay(shown, pending.patch),
            _ => shown,
        }
    }

    /// Formatting waits for text typed at this byte of the paragraph.
    fn waits_at(&self, at: u32) -> bool {
        self.pending
            .is_some_and(|pending| pending.block == self.block && pending.at == at)
    }

    /// The word the caret is inside of, not at an edge of, as Word formats it.
    fn word_at(&self, at: u32) -> Option<(u32, u32)> {
        let (start, end) = word_around(&self.text, at as usize)?;
        let start = (start as u32).max(self.marker_end());
        (start < at).then_some((start, end as u32))
    }

    /// Set or clear marks over a byte range of the known formatting, before the
    /// engine says so.
    fn paint(&mut self, start: u32, end: u32, patch: FormatPatch) {
        if self.runs.is_empty() {
            let end = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
            self.runs.push(MarkRun { end, marks: 0 });
        }
        for cut in [start, end] {
            let mut from = 0;
            if let Some(index) = self.runs.iter().position(|run| {
                let inside = from < cut && cut < run.end;
                from = run.end;
                inside
            }) {
                let marks = self.runs[index].marks;
                self.runs.insert(index, MarkRun { end: cut, marks });
            }
        }
        let mut from = 0;
        for run in &mut self.runs {
            if from >= start && run.end <= end && run.marks & marks::MARKER == 0 {
                for (bit, value) in [
                    (marks::BOLD, patch.bold),
                    (marks::ITALIC, patch.italic),
                    (marks::UNDERLINE, patch.underline),
                ] {
                    match value {
                        Some(true) => run.marks |= bit,
                        Some(false) => run.marks &= !bit,
                        None => {}
                    }
                }
            }
            from = run.end;
        }
    }

    /// Bytes `start..end` were replaced with `inserted` bytes. Inserted text takes the
    /// formatting of the character before it.
    fn shift_marks(&mut self, start: u32, end: u32, inserted: u32) {
        let removed = end.saturating_sub(start);
        // Text typed right after a list marker is not part of the marker.
        let after_marker = start == end
            && self
                .runs
                .iter()
                .any(|run| run.end == start && run.marks & marks::MARKER != 0);
        if after_marker && inserted > 0 && self.runs.last().is_some_and(|run| run.end == start) {
            self.runs.push(MarkRun {
                end: start,
                marks: 0,
            });
        }
        let mut seen_marker = false;
        for run in &mut self.runs {
            let marker_edge =
                after_marker && !seen_marker && run.end == start && run.marks & marks::MARKER != 0;
            seen_marker |= marker_edge;
            run.end = if run.end < start || (run.end == start && start != end) || marker_edge {
                run.end
            } else if run.end >= end {
                (run.end - removed).saturating_add(inserted)
            } else {
                start.saturating_add(inserted)
            };
        }
        // Stretches left empty go.
        let mut last = 0;
        self.runs.retain(|run| {
            let keep = run.end > last;
            if keep {
                last = run.end;
            }
            keep
        });
    }

    /// Text input as an edit. A character typed right after the one before it, soon
    /// enough and in the same word, joins its undo step, as in Word. Text typed where
    /// formatting waits takes that formatting.
    fn typed(&mut self, edit: TextEdit) -> Command {
        let lines = edit.text.contains(['\n', '\r']);
        let format = match self.pending {
            Some(pending)
                if edit.start == edit.end
                    && !lines
                    && !edit.text.is_empty()
                    && self.waits_at(edit.start) =>
            {
                Some(pending.patch)
            }
            _ => None,
        };
        let length = u32::try_from(edit.text.len()).unwrap_or(u32::MAX);
        let end = edit.start.saturating_add(length);
        self.pending = format.map(|patch| Pending {
            block: edit.block,
            at: end,
            patch,
        });
        if let Some(patch) = format {
            self.paint(edit.start, end, patch);
        }
        let word = std::mem::take(&mut self.spelled) && !edit.text.is_empty();
        let one =
            edit.start == edit.end && (word || edit.text.graphemes(true).count() == 1) && !lines;
        if !one {
            self.run = None;
            return match format {
                Some(format) => Command::Type(Typed {
                    edit,
                    join: false,
                    format,
                }),
                None => Command::Text(edit),
            };
        }
        let mut letters = edit.text.graphemes(true);
        let first = letters.next().is_some_and(is_space);
        let space = letters.next_back().map_or(first, is_space);
        let join = self.run.is_some_and(|run| {
            run.block == edit.block
                && run.end == edit.start
                && self.now.saturating_sub(run.at) <= RUN_PAUSE_MS
                && (first || !run.space)
        });
        self.run = Some(TypingRun {
            block: edit.block,
            end,
            at: self.now,
            space,
        });
        if join || word || format.is_some() {
            Command::Type(Typed {
                edit,
                join,
                format: format.unwrap_or_default(),
            })
        } else {
            Command::Text(edit)
        }
    }

    pub fn surface(&self) -> Option<Surface> {
        let window = self.window.as_ref()?;
        Some(Surface {
            block: self.block,
            text: self.text.clone(),
            rtl: window.rtl,
            cell: self.cell,
            mark: match self.marker_end() {
                // Most paragraphs have none, and some are long.
                0 => 0,
                end => {
                    GraphemeIndex::new(&self.text)
                        .snap_utf8(end, Snap::Forward)
                        .utf16
                }
            },
            bounds: window.bounds,
            caret: window.caret,
            select: self.select,
            backward: match (self.anchor, self.wanted) {
                (Some(anchor), Some(focus)) => {
                    (anchor.block, anchor.byte) > (focus.block, focus.byte)
                }
                _ => false,
            },
            read_only: self.settling || self.suspended || self.blocked,
            blocks: self.blocks,
        })
    }

    fn locate(&mut self) -> Vec<Intent> {
        // While edits are on their way the answer would describe an older document.
        // The acknowledgement asks again. A place that is asked for already comes by itself.
        let quiet = self.unacked == 0 && self.moving.is_none();
        match self.wanted {
            Some(point) if quiet && !self.suspended && !self.is_composing() => {
                if self.undone {
                    self.put(CaretAsk::Changed(point))
                } else {
                    self.show(point)
                }
            }
            _ => Vec::new(),
        }
    }

    fn put(&mut self, ask: CaretAsk) -> Vec<Intent> {
        self.ask = self.ask.wrapping_add(1);
        self.asking = true;
        vec![Intent::Ask(ask)]
    }

    /// Ask where a caret is, with what is selected.
    fn show(&mut self, mut focus: TextPoint) -> Vec<Intent> {
        if self.beside {
            focus.affinity = Affinity::Upstream;
        }
        self.put(CaretAsk::Show(Selection {
            anchor: self.anchor.unwrap_or(focus),
            focus,
        }))
    }

    /// Ask again where everything is, such as when other lines come into view.
    pub fn look(&mut self) -> Step {
        if self.window.is_none() || self.moving.is_some() || self.settling {
            return Step::default();
        }
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// Nothing the engine has to say first is out.
    fn quiet(&self) -> bool {
        !self.settling
            && !self.suspended
            && !self.blocked
            && self.taking.is_none()
            && self.moving.is_none()
            && !self.is_composing()
            && (self.window.is_some() || self.wanted.is_none() || self.barred)
    }

    /// What is done now has to wait for its turn.
    pub fn waits(&self) -> bool {
        !self.quiet() || !self.held.is_empty() || self.unacked >= MAX_AHEAD
    }

    /// Do it now, or after what the engine is asked.
    fn take(&mut self, what: Held) -> Step {
        if self.is_composing() {
            return Step::default();
        }
        if let (Held::Press(.., Reach::Drag), Some(Held::Press(.., Reach::Drag))) =
            (&what, self.held.back())
        {
            // Only the last place of the pointer counts.
            self.held.pop_back();
        }
        let mut full = None;
        if self.held.len() < MAX_HELD {
            self.held.push_back(what);
        } else if let (Held::Text(text), Some(Held::Text(last) | Held::Composed(last))) =
            (&what, self.held.back_mut())
        {
            // No letter is dropped, however many wait.
            last.push_str(text);
        } else if !matches!(what, Held::Press(.., Reach::Drag)) {
            full = Some(Notice::Full);
            if let Some(text) = self.text_of(what) {
                self.keep(&text);
                full = Some(Notice::Untaken);
            }
        }
        if self.stopped {
            return self.give_up(Step::handled());
        }
        let texts = self
            .held
            .iter()
            .filter(|what| matches!(what, Held::Text(_) | Held::Composed(_)))
            .count();
        // Said with the first letter that waits, and not with every one.
        let said = self.blocked && texts == 1;
        self.replay(Step {
            notice: full.or(said.then_some(Notice::Waiting)),
            render: full.is_some(),
            ..Step::handled()
        })
    }

    /// Do what was held, until something needs an answer again.
    fn replay(&mut self, mut step: Step) -> Step {
        while self.quiet() {
            let waits = matches!(
                self.held.front(),
                Some(
                    Held::Move(..)
                        | Held::Press(..)
                        | Held::All
                        | Held::Word(_)
                        | Held::Copy(..)
                        | Held::Draft
                )
            );
            if (waits && self.unacked > 0) || self.unacked >= MAX_AHEAD {
                break;
            }
            let Some(what) = self.held.pop_front() else {
                break;
            };
            let what = self.spell(what);
            let next = self.act(what);
            self.spelled = false;
            step.intents.extend(next.intents);
            step.render |= next.render;
            step.notice = next.notice.or(step.notice);
        }
        step
    }

    /// Letters that waited one behind the other go in as one edit, as far as undo takes them
    /// back together: a word with the spaces after it. A phone and some browsers compose each
    /// letter by itself, which is typing too.
    fn spell(&mut self, what: Held) -> Held {
        let one = |text: &str| text.graphemes(true).count() == 1 && !text.contains(['\n', '\r']);
        let mut word = match what {
            Held::Text(text) | Held::Composed(text) if self.window.is_some() && one(&text) => text,
            what => return what,
        };
        let mut space = is_space(&word);
        while let Some(Held::Text(next) | Held::Composed(next)) = self.held.front() {
            let ends = space && !is_space(next);
            if !one(next) || ends || word.len() + next.len() > MAX_TYPED_RUN_BYTES {
                break;
            }
            space = is_space(next);
            word.push_str(next);
            self.held.pop_front();
            self.spelled = true;
        }
        Held::Text(word)
    }

    /// Text typed in one go before there was a caret is one edit, and one step to undo.
    /// What was done in between keeps its place.
    fn join_held(&mut self) {
        for what in std::mem::take(&mut self.held) {
            let typed = is_typed(&what) && self.held.back().is_some_and(is_typed);
            if let (
                Held::Text(more) | Held::Composed(more),
                Some(Held::Text(text) | Held::Composed(text)),
            ) = (&what, self.held.back_mut())
            {
                if text.len() + more.len() <= MAX_PARAGRAPH_BYTES {
                    let mut text = std::mem::take(text);
                    text.push_str(more);
                    self.held.pop_back();
                    self.held.push_back(if typed {
                        Held::Composed(text)
                    } else {
                        Held::Text(text)
                    });
                    continue;
                }
            }
            self.held.push_back(what);
        }
    }

    fn act(&mut self, what: Held) -> Step {
        if self.window.is_none() && !matches!(what, Held::Press(..) | Held::All) {
            // There is no text to put it in, or none that can be shown. What was typed is kept.
            // A key that moves goes away from there.
            if !matches!(what, Held::Move(..)) {
                if let Held::Key(key @ (Key::Undo | Key::Redo)) = what {
                    // What was put in is taken back.
                    return self.do_key(key);
                }
                let Some(mut text) = self.text_of(what) else {
                    return Step::handled();
                };
                // With what was typed right behind it, as far as that was not taken back.
                self.waiting(&mut text);
                if text.is_empty() {
                    return Step::handled();
                }
                // Said with the first letter, and not with every one.
                let said = self.draft.is_none();
                self.keep(&text);
                return Step {
                    render: true,
                    notice: said.then_some(if self.barred {
                        Notice::TooLong
                    } else {
                        Notice::Conflict
                    }),
                    ..Step::handled()
                };
            }
        }
        let selection = self.wanted.map(|focus| Selection {
            anchor: self.anchor.unwrap_or(focus),
            focus,
        });
        let writes = matches!(
            what,
            Held::Text(_) | Held::Composed(_) | Held::Paste(_) | Held::Swap(_)
        );
        let moving = (!writes).then(|| what.clone());
        let ask = match what {
            Held::Key(key) => {
                let step = self.do_key(key);
                // The browser is not there any more to take the letter away.
                return match key {
                    Key::Backspace if !step.handled => self.letter(true),
                    Key::Delete if !step.handled => self.letter(false),
                    _ => step,
                };
            }
            Held::Text(text) => return self.insert(&text),
            Held::Composed(text) => {
                self.composed = true;
                let step = self.insert(&text);
                self.composed = false;
                return step;
            }
            Held::Swap(swap) => return self.swap(swap),
            Held::Draft => return self.insert_draft(),
            Held::Paste(own) => {
                let text = self.clip.clone().unwrap_or(own);
                if text.is_empty() {
                    return Step::handled();
                }
                return self.insert(&text);
            }
            Held::Copy(cut, number) => {
                let (from, to) = self.ends();
                let Some(selection) = selection.filter(|_| from != to) else {
                    return Step::handled();
                };
                self.taking = Some(cut);
                self.takes = number;
                return Step {
                    intents: vec![Intent::Ask(CaretAsk::Copy(selection))],
                    ..Step::handled()
                };
            }
            Held::Word(back) if self.ends().0 == self.ends().1 => {
                let at = self.ends().0 .1;
                // At the start or the end of a paragraph there is no word on that side: it
                // joins the one beside it, as in the desktop app.
                let alone = if back {
                    at <= self.marker_end()
                } else {
                    at >= bytes_of(&self.text)
                };
                if alone {
                    return self.do_key(if back { Key::Backspace } else { Key::Delete });
                }
                self.held.push_front(Held::Erase(back));
                let motion = if back {
                    Motion::WordBack
                } else {
                    Motion::WordOn
                };
                return self.act(Held::Move(motion, true));
            }
            Held::Word(_) => {
                self.erasing = Some(false);
                return self.insert("");
            }
            Held::Erase(back) => {
                let (from, to) = self.ends();
                return if from == to {
                    self.do_key(if back { Key::Backspace } else { Key::Delete })
                } else {
                    // The word was selected here, and not by who types.
                    self.erasing = Some(true);
                    self.insert("")
                };
            }
            Held::Move(motion, extend) => {
                self.tabbed = motion == Motion::NextCell;
                selection.map(|selection| CaretAsk::Move {
                    selection,
                    motion,
                    extend,
                    trail: self.trail,
                    // The shell knows the height of the view.
                    page: 0,
                })
            }
            Held::Press(point, unit, reach) => {
                self.trail = Trail::default();
                self.base = match reach {
                    Reach::New => None,
                    Reach::Drag => self.base,
                    Reach::Extend => selection.map(|selection| Selection {
                        focus: selection.anchor,
                        ..selection
                    }),
                };
                (reach != Reach::Drag || self.base.is_some()).then_some(CaretAsk::Hit {
                    point,
                    unit,
                    base: self.base,
                })
            }
            Held::All => Some(CaretAsk::All),
        };
        let Some(ask) = ask else {
            return Step::default();
        };
        self.break_run();
        self.moving = moving;
        self.join_tail = None;
        self.seek = 0;
        Step {
            intents: self.put(ask),
            ..Step::handled()
        }
    }

    /// Move the caret, or the end of the selection.
    pub fn go(&mut self, motion: Motion, extend: bool, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::Move(motion, extend))
    }

    /// The pointer went down on the page or moved with its button down.
    pub fn press(&mut self, point: Point, unit: Unit, reach: Reach, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::Press(point, unit, reach))
    }

    pub fn select_all(&mut self, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::All)
    }

    /// Text that did not come through the input element, such as from the clipboard.
    pub fn text(&mut self, text: &str, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::Text(text.to_owned()))
    }

    /// Take what is selected to the clipboard when its turn comes, and with `cut` delete it
    /// once it is there. The same text is taken and deleted, whatever is selected by then.
    pub fn copy(&mut self, cut: bool, select: (u32, u32)) -> Step {
        self.adopt(select);
        if !self.is_copying() {
            self.clip = None;
        }
        self.copies = self.copies.wrapping_add(1);
        self.take(Held::Copy(cut, self.copies))
    }

    /// Number of the last copy that was asked for.
    pub fn copies(&self) -> u32 {
        self.copies
    }

    /// Number of the copy whose text the engine is asked for.
    pub fn takes(&self) -> u32 {
        self.takes
    }

    /// The clipboard does not have yet what was copied here.
    pub fn is_copying(&self) -> bool {
        self.taking.is_some() || self.held.iter().any(|what| matches!(what, Held::Copy(..)))
    }

    /// Paste what is still on its way to the clipboard. `own` is what the clipboard has
    /// now, for when nothing comes of the copy.
    pub fn paste(&mut self, own: &str, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::Paste(own.to_owned()))
    }

    /// The clipboard did not take the text. A paste that waits for it is dropped, and what
    /// else was done since is not done to the selection, which is still there.
    fn uncopied(&mut self) {
        self.clip = None;
        let copy = |what: &Held| matches!(what, Held::Copy(..));
        let mut mine = true;
        self.held.retain(|what| {
            mine &= !copy(what);
            !(mine && matches!(what, Held::Paste(_)))
        });
        let (_, (block, byte)) = self.ends();
        self.anchor = None;
        self.rects.clear();
        self.trail = Trail::default();
        self.beside = false;
        self.wanted = Some(downstream(block, byte));
        if block == self.block {
            let at = GraphemeIndex::new(&self.text)
                .snap_utf8(byte, Snap::Back)
                .utf16;
            self.select = (at, at);
        } else {
            // Its text is not known here.
            self.settling = true;
            self.epoch = self.epoch.wrapping_add(1);
        }
    }

    /// The clipboard has this text now, or did not take it.
    pub fn taken(&mut self, number: u32, text: Option<String>) -> Step {
        if number != self.takes {
            return Step::default();
        }
        let Some(cut) = self.taking.take() else {
            return Step::default();
        };
        let step = if text.is_none() {
            // A copy with nothing behind it can be tried again: its selection stays.
            let intents = if cut || !self.held.is_empty() {
                self.uncopied();
                self.locate()
            } else {
                Vec::new()
            };
            Step {
                intents,
                handled: true,
                render: true,
                notice: Some(Notice::Uncopied),
            }
        } else if cut {
            self.erasing = Some(false);
            self.insert("")
        } else {
            Step::handled()
        };
        if text.is_some() {
            self.clip = text;
        }
        self.replay(step)
    }

    /// Edits of a stopped worker wait for a decision, or not any more. `busy` while the
    /// engine has edits to do. What is typed meanwhile goes in after them.
    pub fn block(&mut self, drafts: bool, busy: bool) -> Step {
        let blocked = drafts || (self.blocked && busy);
        if let Some(lost) = self.lost.as_mut().filter(|_| self.blocked && !drafts) {
            lost.sent |= busy;
        }
        if blocked == self.blocked {
            return Step::default();
        }
        self.blocked = blocked;
        if !blocked {
            self.found();
        }
        if blocked || self.suspended || self.window.is_none() {
            return Step::render();
        }
        // The text has them now, or never will.
        self.settling = true;
        self.epoch = self.epoch.wrapping_add(1);
        let intents = self.locate();
        self.replay(Step {
            intents,
            ..Step::render()
        })
    }

    /// Take away what is selected, or else a word.
    pub fn erase(&mut self, back: bool, select: (u32, u32)) -> Step {
        self.adopt(select);
        self.take(Held::Word(back))
    }

    /// The engine says where the caret and the selection are.
    pub fn viewed(&mut self, ask: u32, view: CaretView) -> Step {
        self.asking &= ask != self.ask;
        let stale = ask != self.ask || self.unacked > 0;
        if self.is_composing() || stale || self.suspended {
            // The text went on since. It still says where the caret is drawn, unless that
            // is in another paragraph. A composing surface is never replaced.
            let here = view.cell == self.cell && view.caret.point.block == self.block;
            if !stale && self.moving.take().is_some() {
                // What is composed goes where the caret was on its way to.
                self.tabbed = false;
                self.cell = view.cell;
                self.wanted = Some(view.caret.point);
                self.anchor = (view.anchor != view.caret.point).then_some(view.anchor);
                self.settling = true;
                return Step::default();
            }
            if let (Some(window), true) = (self.window.as_mut(), here && !self.settling) {
                window.caret = view.caret.caret;
                window.bounds = view.caret.bounds;
                self.rects = view.rects;
            }
            return Step::default();
        }
        let CaretView {
            cell,
            caret,
            anchor,
            trail,
            marks,
            rects,
            look,
        } = view;
        let moved = self.moving.take().is_some();
        self.barred = false;
        if let (true, Some(at)) = (std::mem::take(&mut self.tabbed) && cell == self.cell, cell) {
            // Tab in the last cell adds a row, and goes to it.
            self.settling = true;
            self.held.push_front(Held::Move(Motion::NextCell, false));
            return Step {
                intents: self.send(vec![Command::Doc(DocEdit::AddRow { block: at.block })]),
                ..Step::handled()
            };
        }
        if let Some(tail) = self.join_tail.take() {
            let target = bytes_of(&caret.text).saturating_sub(tail);
            if target != caret.point.byte {
                self.wanted = Some(downstream(caret.point.block, target));
                return Step {
                    intents: self.locate(),
                    ..Step::default()
                };
            }
        }
        if self.window.is_none() {
            self.join_held();
        }
        let point = caret.point;
        let same = cell == self.cell && self.block == point.block;
        if self.window.is_none() || !same || self.text != caret.text {
            self.epoch = self.epoch.wrapping_add(1);
        }
        let opens = self.opens.take().filter(|_| !moved);
        if !same {
            self.break_run();
        }
        if let Some(space) = opens {
            self.run = Some(TypingRun {
                block: point.block,
                end: point.byte,
                at: self.now,
                space,
            });
        }
        self.text.clone_from(&caret.text);
        self.cell = cell;
        self.block = point.block;
        self.blocks = caret.blocks;
        self.runs.clone_from(&caret.runs);
        self.list = caret.list;
        let index = GraphemeIndex::new(&caret.text);
        let unit = |byte| index.snap_utf8(byte, Snap::Back).utf16;
        let at = unit(point.byte);
        // Of a selection that goes on in other paragraphs, the part in this one.
        let from = match anchor.block.cmp(&point.block) {
            std::cmp::Ordering::Less => unit(self.marker_end()),
            std::cmp::Ordering::Equal => unit(anchor.byte),
            std::cmp::Ordering::Greater => unit(u32::MAX),
        };
        self.select = (at.min(from), at.max(from));
        self.anchor = ((anchor.block, anchor.byte) != (point.block, point.byte)).then_some(anchor);
        self.common = marks;
        self.look = look.unwrap_or_default();
        self.sets = false;
        self.rects = rects;
        if moved {
            self.trail = trail;
            self.beside = false;
            self.base = self.base.or(Some(Selection {
                anchor,
                focus: point,
            }));
        }
        self.wanted = Some(point);
        self.stable = Some(point);
        self.settling = false;
        self.over = false;
        if std::mem::take(&mut self.undone) {
            self.beside = false;
        }
        self.seek = 0;
        self.window = Some(caret);
        self.replay(Step::render())
    }

    /// The engine has no answer to a question.
    pub fn failed(&mut self, ask: u32, code: WebErrorCode) -> Step {
        if ask != self.ask {
            return Step::default();
        }
        self.asking = false;
        if self.moving.take().is_some() {
            // Nowhere to go: the caret stays.
            self.tabbed = false;
            if code == WebErrorCode::Limit {
                // What was typed for there is not put in here.
                self.keep_waiting();
            }
            return self.replay(Step {
                notice: (code == WebErrorCode::Limit).then_some(Notice::TooLong),
                ..Step::render()
            });
        }
        self.locate_failed(code)
    }

    /// The engine could not place a caret at the wanted position.
    fn locate_failed(&mut self, code: WebErrorCode) -> Step {
        if self.is_composing() || self.suspended {
            return Step::default();
        }
        self.join_tail = None;
        self.anchor = None;
        self.undone = false;
        if code == WebErrorCode::Limit {
            // The paragraph is there and only too long. Any other one is the wrong place for
            // what is typed.
            self.seek = 0;
            self.settling = false;
            self.leave_text();
            self.rects.clear();
            self.epoch = self.epoch.wrapping_add(1);
            self.barred = true;
            // The caret is here now. An edit refused later does not send it back.
            self.stable = self.wanted;
            self.keep_waiting();
            return self.replay(Step {
                notice: Some(Notice::TooLong),
                ..Step::render()
            });
        }
        if let Some(cell) = self.cell.take() {
            // The cell went away. Look around the place its table had.
            self.wanted = Some(downstream(cell.block.saturating_add(1), 0));
        }
        if self.seek == 0 && self.settling {
            // The paragraph went away under the caret. Look for the nearest one before it.
            self.seek = -1;
        }
        // Backwards there is always an earlier block to try. Forwards, a block that
        // is not a paragraph is skipped, and one that does not exist ends the search.
        let onward = self.seek < 0 || (self.seek > 0 && code == WebErrorCode::Unsupported);
        if let (Some(wanted), true) = (self.wanted, onward) {
            let next = if self.seek < 0 {
                wanted.block.checked_sub(1).map(end_of)
            } else {
                wanted
                    .block
                    .checked_add(1)
                    .map(|block| downstream(block, 0))
            };
            if let Some(next) = next {
                self.wanted = Some(next);
                return Step {
                    intents: self.locate(),
                    ..Step::default()
                };
            }
        }
        // Nowhere to go. Stay where the engine last confirmed a caret.
        let lost = self.settling;
        self.seek = 0;
        self.settling = false;
        self.wanted = self.stable;
        if lost {
            self.leave_text();
            self.stable = None;
            self.wanted = None;
        }
        self.replay(Step::render())
    }

    /// There is no caret any more. Nor is there text in the input element: what comes from it
    /// next is new.
    fn leave_text(&mut self) {
        self.window = None;
        self.text.clear();
        self.runs.clear();
        self.list = None;
        self.look = ParagraphLook::default();
        self.select = (0, 0);
    }

    fn bytes(&self, start: u32, end: u32) -> (u32, u32) {
        let index = GraphemeIndex::new(&self.text);
        let (low, high) = (start.min(end), start.max(end));
        if low == high {
            let at = index.snap_utf16(low, Snap::Back).utf8;
            return (at, at);
        }
        (
            index.snap_utf16(low, Snap::Back).utf8,
            index.snap_utf16(high, Snap::Forward).utf8,
        )
    }

    /// A composed word can wait for its turn. Over a restart the text around it may change, so
    /// it does only where there is none yet.
    fn can_wait(&self) -> bool {
        !self.suspended || self.window.is_none()
    }

    fn can_edit(&self) -> bool {
        self.window.is_some() && !self.settling && !self.suspended
    }

    fn settle(&mut self, outcome: Outcome, value: &str, select: (u32, u32)) -> Step {
        let drafted = std::mem::take(&mut self.drafted);
        let early = std::mem::take(&mut self.early) && self.can_wait();
        match outcome {
            // Nothing came of the word the page shows: it is drawn without it.
            Outcome::Ignore if drafted || early => {
                let intents = self.locate();
                self.replay(Step {
                    intents,
                    ..Step::default()
                })
            }
            Outcome::Ignore => Step::default(),
            _ if early => self.later(value),
            Outcome::Commit { edit, .. } => {
                if !self.can_edit() {
                    // A composition ended with nowhere to go. Its text is kept.
                    self.keep(&edit.text);
                    return Step {
                        // The paragraph is looked up again now that nothing composes.
                        intents: self.locate(),
                        render: true,
                        notice: Some(Notice::Conflict),
                        ..Step::default()
                    };
                }
                if self.wide().is_some() {
                    let (.., text) = self.composed(value).unwrap_or((0, 0, edit.text));
                    return self.insert(&text);
                }
                self.commit(edit, value, select)
            }
            Outcome::Conflict { draft, .. } => {
                // The draft stays outside the engine until the user decides.
                self.keep(&draft);
                Step {
                    intents: self.locate(),
                    render: true,
                    notice: Some(Notice::Conflict),
                    ..Step::default()
                }
            }
        }
    }

    /// Keep text that could not go in, for its author to review.
    fn keep(&mut self, text: &str) {
        if !text.is_empty() {
            self.draft.get_or_insert_with(String::new).push_str(text);
        }
    }

    /// The text that would be lost with something that waits and cannot be done.
    fn text_of(&self, what: Held) -> Option<String> {
        match what {
            Held::Text(text) | Held::Composed(text) => Some(text),
            Held::Paste(own) => Some(self.clip.clone().unwrap_or(own)),
            Held::Swap(swap) => Some(swap.text),
            Held::Key(Key::Enter) if self.draft.is_some() => Some("\n".to_owned()),
            _ => None,
        }
    }

    /// Nothing that waits gets its turn any more. Its text is put where it is seen.
    fn give_up(&mut self, mut step: Step) -> Step {
        let news = self.draft.is_none();
        while let Some(what) = self.held.pop_front() {
            if let Some(mut text) = self.text_of(what) {
                self.waiting(&mut text);
                self.keep(&text);
                step.render = true;
            }
        }
        if news && self.draft.is_some() {
            step.notice = Some(Notice::Conflict);
        }
        step
    }

    /// What was done to the input element, to be done to the text when its turn comes.
    fn held_input(&self, value: &str, composed: bool) -> Option<Held> {
        if let Some((_, _, text)) = self.composed(value) {
            return Some(if composed {
                Held::Composed(text)
            } else {
                Held::Text(text)
            });
        }
        let edit = diff_edit(&self.text, value, 0)?;
        Some(Held::Swap(Swap {
            cell: self.cell,
            block: self.block,
            head: self.text.get(..edit.end as usize)?.to_owned(),
            start: edit.start,
            text: edit.text,
            composed,
        }))
    }

    /// Put a word in place of another one, if that still stands there. The caret stays
    /// where it is in the text.
    fn swap(&mut self, swap: Swap) -> Step {
        let end = bytes_of(&swap.head);
        let there = (swap.cell, swap.block) == (self.cell, self.block)
            && self.wide().is_none()
            && self.text.starts_with(&swap.head);
        if !there {
            if !swap.composed || swap.text.is_empty() {
                // The word is there as it was typed.
                return Step::handled();
            }
            self.keep(&swap.text);
            return Step {
                handled: true,
                notice: Some(Notice::Conflict),
                ..Step::render()
            };
        }
        let mut value = self.text.clone();
        value.replace_range(swap.start as usize..end as usize, &swap.text);
        let (_, at) = self.bytes(self.select.1, self.select.1);
        let after = swap.start.saturating_add(bytes_of(&swap.text));
        let at = if at >= end { at - end + after } else { after };
        let at = GraphemeIndex::new(&value)
            .snap_utf8(at, Snap::Forward)
            .utf16;
        self.erasing = Some(true);
        let edit = TextEdit {
            block: self.block,
            start: swap.start,
            end,
            text: swap.text,
        };
        Step {
            render: true,
            ..self.commit(edit, &value, (at, at))
        }
    }

    /// What was composed while something waited goes in after it.
    fn later(&mut self, value: &str) -> Step {
        let what = self.held_input(value, true);
        self.held.extend(what);
        if self.stopped {
            return self.give_up(Step::render());
        }
        let intents = self.locate();
        self.replay(Step {
            intents,
            ..Step::render()
        })
    }

    /// What an input method has put in place of the selection: where, and the text.
    fn composed(&self, value: &str) -> Option<(u32, u32, String)> {
        let (start, end) = self.bytes(self.select.0, self.select.1);
        let (before, after) = (
            self.text.get(..start as usize)?,
            self.text.get(end as usize..)?,
        );
        let text = value.strip_prefix(before)?.strip_suffix(after)?;
        Some((start, end, text.to_owned()))
    }

    /// Show the unfinished word of the input method on the page. `caret` is where the
    /// caret of the input element is.
    pub fn compose(&mut self, value: &str, caret: u32) -> Step {
        if !self.is_composing() || !self.can_edit() || self.moving.is_some() || self.unacked > 0 {
            return Step::default();
        }
        if self.blocked || !self.held.is_empty() {
            // Something goes in before it: its place is not known yet.
            return Step::default();
        }
        // An input method may also take back a word that is already there.
        let Some((start, end, text)) = self.composed(value).or_else(|| {
            let edit = diff_edit(&self.text, value, 0)?;
            Some((edit.start, edit.end, edit.text))
        }) else {
            return Step::default();
        };
        let caret = GraphemeIndex::new(value)
            .snap_utf16(caret, Snap::Back)
            .utf8
            .saturating_sub(start)
            .min(bytes_of(&text));
        self.drafted = true;
        let selection = self.wide().unwrap_or(Selection {
            anchor: downstream(self.block, start),
            focus: downstream(self.block, end),
        });
        Step {
            intents: self.put(CaretAsk::Compose {
                selection,
                text,
                caret,
            }),
            ..Step::default()
        }
    }

    /// A letter typed beside the same letter, such as a space in front of a space, can have
    /// gone in on either side of it, by the texts alone. It is the one before the caret.
    fn before_caret(&self, edit: TextEdit, value: &str, select: (u32, u32)) -> TextEdit {
        if edit.start != edit.end || select.0 != select.1 {
            return edit;
        }
        let caret = GraphemeIndex::new(value)
            .snap_utf16(select.1, Snap::Back)
            .utf8;
        let Some(start) = caret.checked_sub(bytes_of(&edit.text)) else {
            return edit;
        };
        let (from, to) = (start as usize, caret as usize);
        let (Some(head), Some(text), Some(tail)) =
            (value.get(..from), value.get(from..to), value.get(to..))
        else {
            return edit;
        };
        let stop = GraphemeIndex::new(&self.text)
            .snap_utf8(start, Snap::Back)
            .utf8;
        let same = stop == start
            && self.text.len() == head.len() + tail.len()
            && self.text.starts_with(head)
            && self.text.ends_with(tail);
        if start == edit.start || !same {
            return edit;
        }
        TextEdit {
            start,
            end: start,
            text: text.to_owned(),
            ..edit
        }
    }

    /// Send an edit of this paragraph that makes it `value`.
    fn commit(&mut self, edit: TextEdit, value: &str, select: (u32, u32)) -> Step {
        let edit = self.before_caret(edit, value, select);
        let picked = self.picked();
        // Whatever the browser calls it: keyboards of phones delete by composing less.
        let nothing = std::mem::take(&mut self.erasing)
            .unwrap_or(self.select.0 == self.select.1 && self.anchor.is_none());
        self.picked = picked.filter(|_| !nothing);
        let over = self
            .picked
            .map(|_| self.bytes(self.select.0, self.select.1).0);
        let word = self.spelled || self.composed;
        let unsure = self.own_way(edit.start, edit.end);
        self.shift_marks(edit.start, edit.end, bytes_of(&edit.text));
        value.clone_into(&mut self.text);
        self.select = select;
        let (_, byte) = self.bytes(select.1, select.1);
        self.epoch = self.epoch.wrapping_add(1);
        // The engine turns a line ending into a new paragraph, so what this
        // one holds afterwards is read back from it.
        let breaks = edit.text.contains(['\n', '\r']);
        self.settling |= breaks;
        if breaks {
            self.break_run();
        }
        let edit = TextEdit {
            block: self.block,
            ..edit
        };
        let erased = nothing && edit.text.is_empty() && edit.start < edit.end;
        let command = if erased {
            // A picture that stands there was not selected either: it stays.
            self.break_run();
            Command::Doc(DocEdit::Erase {
                block: edit.block,
                start: edit.start,
                end: edit.end,
            })
        } else {
            self.typed(edit)
        };
        self.stand(downstream(self.block, byte));
        if unsure {
            self.unsure();
        }
        // Less can be replaced than was selected, so the text says what was typed.
        if let Some(put) = over.and_then(|from| value.get(from as usize..byte as usize)) {
            self.begin_run(put, word, byte);
        }
        Step {
            intents: self.send(vec![command]),
            render: breaks || unsure,
            ..Step::default()
        }
    }

    /// What was typed in place of a selection begins a typing run, which ends at byte `end`:
    /// undo takes the word back as a whole and selects again what was there. `word` when it
    /// is more than a letter, but was typed and not pasted.
    fn begin_run(&mut self, put: &str, word: bool, end: u32) {
        let mut letters = put.graphemes(true);
        let Some(last) = letters.next_back() else {
            return;
        };
        if put.contains(['\n', '\r']) || !(word || letters.next().is_none()) {
            return;
        }
        let space = is_space(last);
        if self.settling {
            self.opens = Some(space);
        } else {
            self.run = Some(TypingRun {
                block: self.block,
                end,
                at: self.now,
                space,
            });
        }
    }

    /// The caret is there after an edit, and nothing is selected.
    fn stand(&mut self, point: TextPoint) {
        self.wanted = Some(point);
        self.typing.push_back(point);
        self.anchor = None;
        self.rects.clear();
        self.trail = Trail::default();
        self.beside = point.byte > 0;
    }

    /// What is selected, from where to where it was selected.
    fn picked(&self) -> Option<Selection> {
        if let (Some(anchor), Some(focus)) = (self.anchor, self.wanted) {
            // Both ends at one place, on two lines, are no selection.
            let some = (anchor.block, anchor.byte) != (focus.block, focus.byte);
            return some.then_some(Selection { anchor, focus });
        }
        let (start, end) = self.bytes(self.select.0, self.select.1);
        (start != end).then(|| Selection {
            anchor: downstream(self.block, start),
            focus: downstream(self.block, end),
        })
    }

    /// Put text in place of some of this paragraph.
    fn put_in(&mut self, start: u32, end: u32, text: String) -> Step {
        let mut value = self.text.clone();
        value.replace_range(start as usize..end as usize, &text);
        let byte = start.saturating_add(bytes_of(&text));
        let at = GraphemeIndex::new(&value)
            .snap_utf8(byte, Snap::Forward)
            .utf16;
        let edit = TextEdit {
            block: self.block,
            start,
            end,
            text,
        };
        Step {
            handled: true,
            render: true,
            ..self.commit(edit, &value, (at, at))
        }
    }

    /// Take away what is selected in this paragraph, or else the letter back or on from
    /// the caret.
    fn letter(&mut self, back: bool) -> Step {
        let (start, end) = self.bytes(self.select.0, self.select.1);
        let index = GraphemeIndex::new(&self.text);
        let range = if start != end {
            Some(start..end)
        } else if back {
            index
                .cluster_before(start)
                .filter(|letter| letter.start >= self.marker_end())
        } else {
            index.cluster_after(end)
        };
        self.erasing = Some(start == end);
        match range {
            Some(range) => self.put_in(range.start, range.end, String::new()),
            None => Step::handled(),
        }
    }

    /// Put text in place of the selection, as one undo step.
    fn insert(&mut self, text: &str) -> Step {
        // A paragraph holds no other controls than these.
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
        let (from, to) = self.ends();
        if from == to && text.is_empty() {
            return Step::handled();
        }
        // A paragraph longer than the engine holds is refused before any part of the text
        // is sent, so that none of it goes in.
        let behind = bytes_of(&self.text).saturating_sub(to.1);
        let tail = (to.0 == self.block).then_some(behind);
        let last = text.matches('\n').count();
        let long = text.split('\n').enumerate().any(|(at, line)| {
            let head = if at == 0 { from.1 } else { 0 };
            let tail = tail.filter(|_| at == last).unwrap_or(0);
            line.len() + head as usize + tail as usize > MAX_PARAGRAPH_BYTES
        });
        if long && !text.is_empty() {
            let again = std::mem::take(&mut self.again);
            if again {
                self.keep(&text);
            }
            return Step {
                render: true,
                notice: Some(if again {
                    Notice::Untaken
                } else {
                    Notice::Rejected
                }),
                ..Step::handled()
            };
        }
        if from.0 == to.0 && !text.contains('\n') {
            return self.put_in(from.1, to.1, text);
        }
        self.erasing = None;
        // Over several paragraphs only the engine knows what is there afterwards. What is
        // behind the caret is, counted from the end, where it was: the number or bullet a
        // new paragraph starts with is not known here.
        let mut commands = Vec::new();
        let (mut at, mut end, mut rest) = (from, to, text.as_str());
        loop {
            let mut cut = rest.len().min(MAX_PARAGRAPH_BYTES);
            if cut < rest.len() {
                // After a whole paragraph, or else between two letters with their marks.
                let line = rest.as_bytes()[..cut].iter().rposition(|b| *b == b'\n');
                cut = line.map_or_else(|| floor_boundary(rest, cut), |at| at + 1);
            }
            let (part, next) = rest.split_at(cut);
            commands.push(Command::Span(SpanEdit {
                from: at,
                to: end,
                change: if commands.is_empty() {
                    SpanChange::Replace(part.to_owned())
                } else {
                    // The engine knows better than this where the part before it ended.
                    SpanChange::More(part.to_owned())
                },
            }));
            at = match part.rsplit_once('\n') {
                Some((lines, last)) => {
                    let lines = lines.matches('\n').count() + 1;
                    (at.0.saturating_add(lines as u32), bytes_of(last))
                }
                None => (at.0, at.1.saturating_add(bytes_of(part))),
            };
            end = at;
            rest = next;
            if rest.is_empty() || cut == 0 {
                break;
            }
            // Each part has its place, and `stand` gives the last one its own. When the page
            // cannot hand over a later part, the caret goes to where the ones before it end.
            self.typing.push_back(downstream(at.0, at.1));
        }
        self.picked = self.picked();
        self.over = from.0 != to.0;
        self.break_run();
        self.settling = true;
        self.epoch = self.epoch.wrapping_add(1);
        self.stand(downstream(at.0, at.1));
        self.join_tail = tail.filter(|_| at.0 != from.0);
        self.beside &= !text.ends_with('\n');
        // Selected upwards, what is behind the text is in a paragraph that is not known here,
        // and the new one can start with a number.
        let blind = tail.is_none() && at.0 != from.0;
        if blind || self.special() {
            self.unsure();
        }
        if self.picked.is_some() {
            self.begin_run(&text, self.spelled || self.composed, at.1);
        }
        Step {
            intents: self.send(commands),
            render: true,
            ..Step::handled()
        }
    }

    /// The word that is kept already is told once more. What the browser put behind it since,
    /// such as a space, is kept too. A word that is another one now is not taken for it:
    /// better twice than lost.
    fn is_late(&mut self, value: &str) -> bool {
        if self.window.is_some() || self.is_composing() {
            return false;
        }
        let Some((word, kept)) = &mut self.late else {
            return false;
        };
        if kept.starts_with(value) && value.starts_with(word.as_str()) {
            return true;
        }
        let Some(more) = value.strip_prefix(kept.as_str()) else {
            return false;
        };
        value.clone_into(kept);
        // A space alone is nothing to ask about, once the word was dropped.
        if self.draft.is_some() || !more.trim().is_empty() {
            self.keep(more);
        }
        true
    }

    pub fn composition_start(&mut self) {
        (self.left, self.late) = (None, None);
        self.erasing = None;
        self.early = self.waits() && self.can_wait();
        self.reconciler.start(&self.text, self.epoch);
    }

    /// An `input` event with the surface's whole value and its selection.
    pub fn input(&mut self, value: &str, select: (u32, u32)) -> Step {
        if self.is_late(value) {
            return Step::render();
        }
        if self.is_composing() {
            // Nothing is decided before the word is done.
            return Step::default();
        }
        // The paragraph can be another one when this gets its turn. Then the text is kept.
        let blind = !self.can_edit();
        if blind && self.window.is_none() {
            // There is no text yet: all of it is typed, and goes in once there is a caret.
            let step = if value.is_empty() {
                Step::default()
            } else {
                self.take(Held::Text(value.to_owned()))
            };
            return Step {
                render: true,
                ..step
            };
        }
        let outcome = self.reconciler.input(value, &self.text);
        if matches!(outcome, Outcome::Commit { .. }) && self.waits() {
            // It takes its turn after what the engine is asked.
            let step = match self.held_input(value, blind) {
                Some(what) => self.take(what),
                None => Step::handled(),
            };
            return Step {
                render: true,
                ..step
            };
        }
        self.settle(outcome, value, select)
    }

    pub fn composition_end(&mut self, value: &str, select: (u32, u32)) -> Step {
        if self.is_late(value) {
            return Step::render();
        }
        let outcome = self
            .reconciler
            .end(value, &self.text, self.epoch, is_rtl_text(value));
        self.settle_word(outcome, value, select)
    }

    /// Focus left the surface. An open composition ends with what is visible.
    pub fn blur(&mut self, value: &str, select: (u32, u32)) -> Step {
        self.left = self.is_composing().then(|| value.to_owned());
        let outcome = self
            .reconciler
            .blur(value, &self.text, self.epoch, is_rtl_text(value));
        self.settle_word(outcome, value, select)
    }

    fn settle_word(&mut self, outcome: Outcome, value: &str, select: (u32, u32)) -> Step {
        self.composed = true;
        let step = self.settle(outcome, value, select);
        self.composed = false;
        step
    }

    fn send(&mut self, commands: Vec<Command>) -> Vec<Intent> {
        let cell = self.cell;
        for command in &commands {
            self.unacked = self.unacked.saturating_add(1);
            if !only_look(command) {
                self.unsettled = self.unacked;
            }
        }
        let command = |command: Command| match cell {
            Some(cell) if command.fits_in_cell() => Command::Within(cell, Box::new(command)),
            _ => command,
        };
        // Only the first of several is made from the selection.
        let mut picked = self.picked.take();
        commands
            .into_iter()
            .map(|edit| match picked.take() {
                Some(selection) => Command::Over(selection, Box::new(command(edit))),
                None => command(edit),
            })
            .map(Intent::Edit)
            .collect()
    }

    /// Take away all formatting of characters, as the desktop app does: without a
    /// selection that of the whole paragraph.
    fn clear(&mut self) -> Step {
        let (from, to) = self.ends();
        self.picked = self.picked();
        self.break_run();
        self.common = 0;
        let part = if from == to {
            (0, bytes_of(&self.text))
        } else {
            self.bytes(self.select.0, self.select.1)
        };
        let plain = Some(false);
        self.paint(
            part.0,
            part.1,
            FormatPatch {
                bold: plain,
                italic: plain,
                underline: plain,
            },
        );
        // A whole paragraph also leaves its list, so it is read again.
        self.settling = true;
        self.epoch = self.epoch.wrapping_add(1);
        Step {
            intents: self.send(vec![Command::Span(SpanEdit {
                from,
                to,
                change: SpanChange::Clear,
            })]),
            render: true,
            notice: Some(Notice::Cleared),
            ..Step::handled()
        }
    }

    fn format_bytes(
        &mut self,
        start: u32,
        end: u32,
        patch: FormatPatch,
        select: (u32, u32),
    ) -> Step {
        self.picked = if select.0 == select.1 {
            None
        } else {
            self.picked()
        };
        self.select = select;
        self.break_run();
        self.paint(start, end, patch);
        let intents = self.send(vec![Command::Doc(DocEdit::Format {
            block: self.block,
            start,
            end,
            patch,
        })]);
        Step {
            intents,
            handled: true,
            ..Step::default()
        }
    }

    /// Switch one of bold, italic or underline: off when the whole selection has it,
    /// on otherwise. A caret inside a word formats the word, as in Word. A caret
    /// anywhere else, between words or in an empty paragraph, keeps the switch for
    /// the text typed next, as Word does.
    pub fn toggle(&mut self, mark: u8, select: (u32, u32)) -> Step {
        if self.is_composing() || !self.can_edit() {
            return Step::default();
        }
        if ![marks::BOLD, marks::ITALIC, marks::UNDERLINE].contains(&mark) {
            return Step::default();
        }
        if self.wide().is_some() {
            let on = self.common & mark == 0;
            let patch = with_mark(FormatPatch::default(), mark, Some(on));
            self.common = overlay(self.common, patch);
            let ((start, end), (from, to)) = (self.bytes(select.0, select.1), self.ends());
            self.paint(start, end, patch);
            self.break_run();
            self.picked = self.picked();
            return Step {
                intents: self.send(vec![Command::Span(SpanEdit {
                    from,
                    to,
                    change: SpanChange::Format(patch),
                })]),
                notice: Some(Notice::Format { mark, on }),
                ..Step::handled()
            };
        }
        let (start, end) = self.bytes(select.0, select.1);
        let word = if start == end {
            self.word_at(start)
        } else {
            Some((start, end))
        };
        let Some((start, end)) = word else {
            let on = self.marks(select) & mark == 0;
            let kept = if self.waits_at(start) {
                self.pending.map(|pending| pending.patch)
            } else {
                None
            };
            // Switching back to what the text there has is no switch at all.
            let had = self.marks_in(start, start) & mark != 0;
            let patch = with_mark(kept.unwrap_or_default(), mark, (on != had).then_some(on));
            self.select = select;
            self.run = None;
            self.pending = (!patch.is_empty()).then_some(Pending {
                block: self.block,
                at: start,
                patch,
            });
            return Step {
                handled: true,
                notice: Some(Notice::Format { mark, on }),
                ..Step::default()
            };
        };
        let on = self.marks_in(start, end) & mark == 0;
        let patch = with_mark(FormatPatch::default(), mark, Some(on));
        let mut step = self.format_bytes(start, end, patch, select);
        step.notice = Some(Notice::Format { mark, on });
        step
    }

    /// Every list item of a selection over several paragraphs a level deeper or back. What
    /// is selected stays selected: the engine says where it is beside the new numbers.
    fn shift(&mut self, deeper: bool) -> Step {
        let (from, to) = self.ends();
        self.picked = self.picked();
        self.epoch = self.epoch.wrapping_add(1);
        self.unsure();
        let level = self.list.map(|level| {
            if deeper {
                (level + 1).min(MAX_LIST_LEVEL)
            } else {
                level.saturating_sub(1)
            }
        });
        Step {
            intents: self.send(vec![Command::Span(SpanEdit {
                from,
                to,
                change: SpanChange::Shift(deeper),
            })]),
            render: true,
            notice: level.map(|level| Notice::List(Some(level))),
            ..Step::handled()
        }
    }

    /// Set the selected paragraphs, or the one the caret is in. The engine says what they
    /// read like then, and where the selection is beside new numbers.
    fn set_paragraphs(&mut self, format: ParagraphFormat) -> Step {
        let listed = matches!(format, ParagraphFormat::Bullets | ParagraphFormat::Numbers);
        let format = if listed && self.look.has(format) == Some(true) {
            ParagraphFormat::NoList
        } else {
            format
        };
        let (from, to) = self.ends();
        self.picked = self.picked();
        self.epoch = self.epoch.wrapping_add(1);
        self.unsure();
        self.sets = true;
        Step {
            intents: self.send(vec![Command::Span(SpanEdit {
                from,
                to,
                change: SpanChange::Paragraph(format),
            })]),
            render: true,
            notice: Some(Notice::Paragraph(format)),
            ..Step::handled()
        }
    }

    /// Put the paragraph at a list level, or take it out of its list. The engine
    /// numbers the list again, so the paragraph is read again: the caret stays
    /// in the text where it was, whatever its marker now reads.
    fn list_edit(&mut self, level: Option<u8>, at: u32) -> Step {
        self.break_run();
        self.list = level;
        self.settling = true;
        self.epoch = self.epoch.wrapping_add(1);
        if level.is_some() {
            let length = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
            self.join_tail = Some(length.saturating_sub(at));
            self.wanted = Some(downstream(self.block, at));
        } else {
            // The marker goes with the list.
            self.wanted = Some(downstream(self.block, 0));
        }
        let intents = self.send(vec![Command::Doc(DocEdit::List {
            block: self.block,
            level,
        })]);
        Step {
            intents,
            handled: true,
            render: true,
            notice: Some(Notice::List(level)),
        }
    }

    fn history(&mut self, edit: DocEdit) -> Step {
        self.anchor = None;
        self.rects.clear();
        self.trail = Trail::default();
        self.join_tail = None;
        // The whole document may change, so the paragraph is looked up again. The caret
        // goes to what changed, wherever it was before.
        self.undone = true;
        self.settling = true;
        self.break_run();
        self.epoch = self.epoch.wrapping_add(1);
        let intents = self.send(vec![Command::Doc(edit)]);
        Step {
            intents,
            handled: true,
            render: true,
            ..Step::default()
        }
    }

    pub fn undo(&mut self) -> Step {
        let nowhere = self.window.is_none() && !self.barred;
        if self.is_composing() || self.suspended || nowhere {
            return Step::default();
        }
        self.history(DocEdit::Undo)
    }

    pub fn redo(&mut self) -> Step {
        let nowhere = self.window.is_none() && !self.barred;
        if self.is_composing() || self.suspended || nowhere {
            return Step::default();
        }
        self.history(DocEdit::Redo)
    }

    /// A key pressed on the surface, with its selection in UTF-16 units.
    pub fn key(&mut self, key: Key, select: (u32, u32)) -> Step {
        // An input method owns every key while it composes.
        if self.is_composing() {
            return Step::default();
        }
        if self.window.is_none() && !self.barred {
            // Tab is the page's. Any other key has its turn once there is a caret.
            return match key {
                Key::Indent | Key::Outdent => Step::default(),
                key => self.take(Held::Key(key)),
            };
        }
        self.adopt(select);
        if let (Key::Indent | Key::Outdent, Some(_)) = (key, self.cell) {
            let motion = if key == Key::Indent {
                Motion::NextCell
            } else {
                Motion::PreviousCell
            };
            return self.take(Held::Move(motion, false));
        }
        // Outside a list, Tab is the page's: it moves focus, even while settling.
        let items = self.wide().is_some() && self.common & marks::MARKER != 0;
        if matches!(key, Key::Indent | Key::Outdent) && self.list.is_none() && !items {
            return Step::default();
        }
        if self.waits() || self.barred {
            return self.take(Held::Key(key));
        }
        self.do_key(key)
    }

    fn do_key(&mut self, key: Key) -> Step {
        let select = self.select;
        let (start, end) = self.bytes(select.0, select.1);
        let wide = self.wide().is_some();
        let collapsed = start == end && !wide;
        let length = bytes_of(&self.text);
        let step = match key {
            Key::Bold => self.toggle(marks::BOLD, select),
            Key::Italic => self.toggle(marks::ITALIC, select),
            Key::Underline => self.toggle(marks::UNDERLINE, select),
            Key::Undo => self.undo(),
            Key::Redo => self.redo(),
            Key::Clear => self.clear(),
            Key::Paragraph(format) => self.set_paragraphs(format),
            Key::Enter if !collapsed => self.insert("\n"),
            Key::Backspace | Key::Delete if wide => self.insert(""),
            // Enter in an empty list item, or Backspace at the start of one, ends the
            // list there instead, as in Word.
            Key::Enter if collapsed && self.list.is_some() && length == self.marker_end() => {
                self.list_edit(None, start)
            }
            Key::Backspace if collapsed && self.list.is_some() && start <= self.marker_end() => {
                self.list_edit(None, start)
            }
            Key::Indent | Key::Outdent if wide => self.shift(key == Key::Indent),
            Key::Indent => match self.list {
                Some(level) if level < MAX_LIST_LEVEL => self.list_edit(Some(level + 1), start),
                // As deep as a list goes: Tab stays in the item.
                Some(_) => Step::handled(),
                // Outside a list Tab moves focus, as it does in any page.
                None => Step::default(),
            },
            Key::Outdent => match self.list {
                Some(level) if level > 0 => self.list_edit(Some(level - 1), start),
                _ => Step::default(),
            },
            Key::Enter if self.special() => {
                // In a form field Enter makes a line of the same paragraph, or nothing.
                let block = self.block;
                self.stand(downstream(block, start));
                self.epoch = self.epoch.wrapping_add(1);
                self.unsure();
                Step {
                    intents: self.send(vec![Command::Doc(DocEdit::Split {
                        block,
                        offset: start,
                    })]),
                    render: true,
                    ..Step::handled()
                }
            }
            Key::Enter => {
                let block = self.block;
                if self.list.is_some() {
                    // In a list the new paragraph is the next item: the engine gives
                    // it a marker and numbers the list again, so it is read back,
                    // with the caret before the text that moved, as in Word.
                    let rest = u32::try_from(self.text.len())
                        .unwrap_or(u32::MAX)
                        .saturating_sub(start.max(self.marker_end()));
                    self.settling = true;
                    self.join_tail = Some(rest);
                    self.block = block.saturating_add(1);
                    self.blocks = self.blocks.saturating_add(1);
                } else {
                    // The rest of the paragraph is the new one, and the caret leads it.
                    self.text.drain(..start as usize);
                    self.shift_marks(0, start, 0);
                    self.block = block.saturating_add(1);
                    self.blocks = self.blocks.saturating_add(1);
                    self.select = (0, 0);
                }
                self.stand(downstream(self.block, 0));
                self.epoch = self.epoch.wrapping_add(1);
                let intents = self.send(vec![Command::Doc(DocEdit::Split {
                    block,
                    offset: start,
                })]);
                Step {
                    intents,
                    handled: true,
                    render: true,
                    ..Step::default()
                }
            }
            Key::Backspace if collapsed && start == 0 && self.block > 0 => {
                // The paragraph before is not known here: wait for the engine.
                self.settling = true;
                self.join_tail = Some(length);
                self.wanted = Some(end_of(self.block - 1));
                self.epoch = self.epoch.wrapping_add(1);
                let intents = self.send(vec![Command::Doc(DocEdit::MergePrevious {
                    block: self.block,
                })]);
                Step {
                    intents,
                    handled: true,
                    render: true,
                    ..Step::default()
                }
            }
            Key::Delete if collapsed && start == length => {
                if self.block.saturating_add(1) >= self.blocks {
                    return Step::handled();
                }
                // What the paragraph after it holds is not known here.
                self.settling = true;
                self.wanted = Some(downstream(self.block, length));
                self.epoch = self.epoch.wrapping_add(1);
                Step {
                    intents: self.send(vec![Command::Doc(DocEdit::MergePrevious {
                        block: self.block + 1,
                    })]),
                    render: true,
                    ..Step::handled()
                }
            }
            Key::Backspace | Key::Delete => Step::default(),
        };
        if step.handled {
            // Anything a key does ends the typing run. Formatting switched for the
            // text typed next waits until the caret goes elsewhere.
            if matches!(key, Key::Bold | Key::Italic | Key::Underline) {
                self.run = None;
            } else {
                self.break_run();
            }
        }
        step
    }

    /// The engine acknowledged edits. Once none is left the caret is looked up again,
    /// because every edit moves the lines under it.
    pub fn advanced(&mut self, idle: bool) -> Step {
        self.typing.pop_front();
        self.unsettled = if idle {
            0
        } else {
            self.unsettled.saturating_sub(1)
        };
        if !idle {
            self.unacked = self.unacked.saturating_sub(1).max(1);
            // The next edit is with the engine already: the caret goes with it.
            let next = self.typing.front().copied();
            // With many more behind it the page is not drawn after each: `hurries` in
            // supervisor.rs counts the same.
            let hurries = self.unacked > 2 && self.unshown < MAX_UNDRAWN_EDITS;
            self.unshown = if hurries { self.unshown + 1 } else { 0 };
            let follows = !hurries && !self.settling && !self.suspended && !self.is_composing();
            let intents = match next.filter(|next| follows && next.block == self.block) {
                Some(next) => self.show(next),
                None => Vec::new(),
            };
            // There is room again for what was typed further ahead.
            return self.replay(Step {
                intents,
                ..Step::default()
            });
        }
        self.unacked = 0;
        if let Some(lost) = self.lost.as_mut() {
            // No other edit is made before that one is in, so it is the one.
            lost.sent = true;
            self.found();
        }
        self.unshown = 0;
        self.again = false;
        self.typing.clear();
        if self.quiet() && !self.held.is_empty() {
            return self.replay(Step::default());
        }
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// The engine refused an edit. The document is as it was before it, so what the
    /// surface assumed is thrown away and read again. `lost` is that edit and the ones
    /// behind it, which are not sent any more.
    pub fn rejected(&mut self, code: WebErrorCode, lost: &[Command]) -> Step {
        // The edits behind it were made to a text that is not there. Where they would go
        // without it is not known, so what was typed in them is kept for its author. So is
        // what a stopped worker left behind, or was kept before.
        let again = std::mem::take(&mut self.again) || self.unacked == 0;
        // A long text whose start is in already: the rest of it is kept, and the caret
        // goes to the end of what is in, which the engine knows.
        let part = goes_on(lost);
        let untaken = (again || part || lost.len() > 1) && self.untaken(lost);
        // What was selected to change its look still is, where it was.
        let in_place = self.unsettled == 0 && lost.iter().all(only_look);
        let selected = self.anchor.filter(|_| in_place);
        self.void();
        self.anchor = selected;
        self.undone = part;
        // A row that is not added is not gone to.
        self.held
            .retain(|what| *what != Held::Move(Motion::NextCell, false));
        let over = std::mem::take(&mut self.over) && code == WebErrorCode::Unsupported;
        let unset = std::mem::take(&mut self.sets) && code == WebErrorCode::Unsupported;
        // With nothing to take back or do again, the text and the caret are where they were:
        // behind what was typed before, also when the engine has not shown that yet.
        let history = only_history(lost);
        if !history && selected.is_none() {
            self.wanted = self.stable.or(self.wanted);
        }
        // In a paragraph that cannot be shown there is nothing to ask for.
        let stays = history && self.barred;
        self.settling = self.window.is_some();
        let step = Step {
            intents: if stays { Vec::new() } else { self.locate() },
            render: true,
            // Nothing left to undo or redo is not worth a message.
            notice: match code {
                _ if untaken => Some(Notice::Untaken),
                WebErrorCode::Conflict => None,
                _ if over => Some(Notice::OverTable),
                _ if unset => Some(Notice::Unset),
                _ => Some(Notice::Rejected),
            },
            ..Step::default()
        };
        if stays {
            self.replay(step)
        } else {
            step
        }
    }

    /// Keep what was typed in edits that do not go in, and what still waits right behind
    /// them. True when there was anything.
    fn untaken(&mut self, lost: &[Command]) -> bool {
        let mut text = typed_in(lost);
        if text.is_empty() {
            return false;
        }
        // Old edits have nothing to do with what is typed now.
        if self.unacked > 0 {
            self.waiting(&mut text);
        }
        self.keep(&text);
        true
    }

    /// Keep what waits to be typed: its place is one the caret cannot be at.
    fn keep_waiting(&mut self) {
        let mut text = String::new();
        self.waiting(&mut text);
        self.keep(&text);
    }

    /// Take what waits to be typed right behind this text, and add it.
    fn waiting(&mut self, text: &mut String) {
        while let Some(what) = self.held.front() {
            match what {
                Held::Text(more) | Held::Composed(more) => text.push_str(more),
                Held::Key(Key::Enter) => text.push('\n'),
                Held::Key(Key::Backspace) => {
                    let last = text.graphemes(true).next_back().map_or(0, bytes_of);
                    shorten(text, last);
                }
                // From here on it is somewhere else.
                _ => break,
            }
            self.held.pop_front();
        }
    }

    /// The last edits, `lost`, did not get as far as the engine. The ones before them did
    /// and are still answered: only after that is it known what the text is, and the
    /// caret stays where the last of them put it.
    pub fn refused(&mut self, lost: &[Command], code: WebErrorCode) -> Step {
        let left = self.unacked.saturating_sub(lost.len() as u32);
        let more = self.untaken(lost);
        let history = only_history(lost);
        if left == 0 {
            // What was typed in them is kept already.
            let step = self.rejected(code, if history { lost } else { &[] });
            return Step {
                notice: if more {
                    Some(Notice::Untaken)
                } else {
                    step.notice
                },
                ..step
            };
        }
        // Undo and redo have no place of their own among those.
        for _ in lost.iter().filter(|_| !history) {
            self.typing.pop_back();
        }
        let wanted = self.typing.back().copied();
        let typing = std::mem::take(&mut self.typing);
        // The ones before them say where the text is, and the selection was made after those.
        let unsettled = self.unsettled;
        let selected = self.anchor.filter(|_| unsettled <= left);
        self.void();
        self.undone = goes_on(lost);
        self.typing = typing;
        self.unacked = left;
        self.unsettled = unsettled.min(left);
        self.settling = true;
        self.anchor = selected;
        if !history && selected.is_none() {
            self.wanted = wanted.or(self.stable).or(self.wanted);
        }
        Step {
            render: true,
            notice: Some(if more {
                Notice::Untaken
            } else {
                Notice::Rejected
            }),
            ..Step::default()
        }
    }

    /// The caret is behind all of the text.
    pub fn at_end(&self) -> bool {
        self.cell.is_none()
            && self.window.is_some()
            && self.wanted.is_some_and(|at| {
                at.block.saturating_add(1) >= self.blocks && at.byte >= bytes_of(&self.text)
            })
    }

    /// An edit that a worker stopped on is in now, or will never be: then the caret is where
    /// it was before.
    fn found(&mut self) {
        if let Some(lost) = self.lost.take().filter(|lost| lost.sent) {
            self.undone = lost.undone;
            self.join_tail = lost.join_tail;
            self.settling = self.window.is_some();
        }
    }

    /// What was on its way counts no more.
    fn void(&mut self) {
        self.unacked = 0;
        self.unsettled = 0;
        self.typing.clear();
        self.break_run();
        self.join_tail = None;
        self.seek = 0;
        self.anchor = None;
        self.rects.clear();
        self.moving = None;
        self.tabbed = false;
        self.undone = false;
        self.lost = None;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The worker stopped and is being restarted. Geometry is void. A composition in
    /// progress stays in the surface, outside the worker.
    pub fn suspend(&mut self) -> Step {
        if self.suspended {
            return Step::default();
        }
        self.suspended = true;
        // The answer to a copy does not come any more.
        let taking = self.taking.take();
        if taking.is_some() {
            self.uncopied();
        }
        let (seek, anchor, moving) = (self.seek, self.anchor, self.moving.take());
        let (undone, join_tail, before) = (self.undone, self.join_tail, self.lost);
        let all_in = self.unacked == 0;
        // What was selected still is, also when edits that only change its look are lost.
        let selected = anchor.filter(|_| self.unsettled == 0);
        self.void();
        self.anchor = selected;
        if all_in {
            // The next worker does every edit again and has the same to say about the last one.
            (self.undone, self.join_tail) = (undone, join_tail);
            self.lost = before;
        } else if undone || join_tail.is_some() {
            // The engine has no such edit. What it would say is about the one before it.
            self.lost = Some(Lost {
                undone,
                join_tail,
                sent: false,
            });
        } else {
            self.lost = before;
        }
        if let Some(lost) = self.lost.as_mut() {
            lost.sent = false;
        }
        if let Some(what) = moving {
            // Never answered: it is done again before what was typed after it.
            self.anchor = anchor;
            self.held.push_front(what);
        }
        if self.window.is_none() {
            // The search for the first paragraph goes on where it was, such as after a table.
            self.seek = seek;
        }
        self.asking = false;
        self.drafted = false;
        Step {
            notice: taking.map(|_| Notice::Uncopied),
            ..Step::render()
        }
    }

    /// The worker stopped and only the user can start it again.
    pub fn stop(&mut self) -> Step {
        let step = self.suspend();
        self.stopped = true;
        self.give_up(step)
    }

    /// Something was typed or done before the document was there, and still waits.
    pub fn is_early(&self) -> bool {
        !self.stopped && (!self.held.is_empty() || self.is_composing())
    }

    /// The document that was opened is not edited here after all. What was typed for it is
    /// put where it is seen.
    pub fn unopened(&mut self) -> Step {
        let word = self.left.take().filter(|word| !word.is_empty());
        self.late = word.map(|word| (word.clone(), word));
        Step {
            // Who asked for the document says what became of it.
            notice: None,
            ..self.stop()
        }
    }

    /// The worker is back with every acknowledged edit replayed. The caret returns
    /// to its logical position.
    pub fn resume(&mut self) -> Step {
        if !self.suspended {
            return Step::default();
        }
        self.suspended = false;
        self.stopped = false;
        self.late = None;
        self.settling = self.window.is_some();
        let intents = self.locate();
        self.replay(Step {
            intents,
            ..Step::render()
        })
    }

    /// Drop the kept draft without applying it.
    pub fn discard_draft(&mut self) -> Step {
        self.draft = None;
        Step::render()
    }

    /// The caret is on its way to where was pressed, and the kept draft is not asked for yet.
    pub fn draft_can_wait(&self) -> bool {
        let press = |what: &Held| matches!(what, Held::Press(..));
        !self.is_composing()
            && !self.suspended
            && !self.held.contains(&Held::Draft)
            && (self.moving.as_ref().is_some_and(press) || self.held.iter().any(press))
    }

    fn insert_draft(&mut self) -> Step {
        let Some(draft) = self.draft.take() else {
            return Step::handled();
        };
        self.break_run();
        self.again = true;
        self.insert(&draft)
    }

    /// Apply the kept draft at the selection, as one edit, after the user confirmed. Behind a
    /// press it goes in where that brings the caret.
    pub fn apply_draft(&mut self, select: (u32, u32)) -> Step {
        if self.draft.is_some() && self.draft_can_wait() {
            self.adopt(select);
            return self.take(Held::Draft);
        }
        if self.is_composing() || !self.can_edit() || self.unacked > 0 || self.waits() {
            return Step::default();
        }
        if self.draft.is_none() {
            return Step::default();
        }
        self.adopt(select);
        self.insert_draft()
    }
}
