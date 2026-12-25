//! In-place editing of one paragraph of a Nosos document, without I/O.
//!
//! The engine owns the document. The shell edits one paragraph at a time through a
//! native input surface placed over it: the engine says where the caret is and what
//! the paragraph holds, the surface owns the text while the user types, and every
//! committed change goes back as one command. This state machine decides what to ask
//! the engine and what the surface shows. It holds no DOM handle.
//!
//! Geometry belongs to one revision. A caret that arrives while edits are still on
//! their way, or while an input method composes, describes a document the user is no
//! longer looking at and is dropped. The logical position is kept instead and asked
//! for again once the engine has caught up, also after a worker restart.

use crate::commands::shortcut_key;
use crate::graphemes::{GraphemeIndex, Snap};
use crate::overlay::{is_rtl_text, Outcome, Reconciler};
use maktab_protocol::web::frame::{
    marks, Caret, Command, DocEdit, FormatPatch, MarkRun, TextEdit, Typed, MAX_LIST_LEVEL,
};
use maktab_protocol::web::patch::{Affinity, TextPoint};
use maktab_protocol::web::WebErrorCode;
use unicode_segmentation::UnicodeSegmentation;

/// What the shell asks of the engine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Intent {
    Locate(TextPoint),
    Edit(Command),
}

/// Keys the document handles itself. Everything else is native text input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Enter,
    Backspace,
    Up,
    Down,
    Bold,
    Italic,
    Underline,
    Undo,
    Redo,
    /// Tab: one list level deeper.
    Indent,
    /// Shift+Tab: one list level up.
    Outdent,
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
        ("ArrowUp", false) => Some(Key::Up),
        ("ArrowDown", false) => Some(Key::Down),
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
    /// A character format, one of [`marks`], was switched on or off.
    Format { mark: u8, on: bool },
    /// Bold, italic and underline were all taken off.
    Cleared,
    /// The paragraph is at this list level now, or out of its list.
    List(Option<u8>),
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
    /// Left, top, width and height of the paragraph, in document pixels.
    pub bounds: [i32; 4],
    /// Left, top, width and height of the caret, in document pixels.
    pub caret: [i32; 4],
    /// Selection start and end in UTF-16 units of `text`.
    pub select: (u32, u32),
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
    /// The paragraph as the surface holds it, with every committed edit applied. Before
    /// the first caret is there: what was typed ahead of it, see [`Self::ahead`].
    text: String,
    block: u32,
    select: (u32, u32),
    reconciler: Reconciler,
    /// Changes whenever the paragraph under the surface does.
    epoch: u32,
    /// Edits sent and not yet acknowledged.
    unacked: u32,
    /// The paragraph is unknown until the next caret arrives.
    settling: bool,
    /// The worker is restarting.
    suspended: bool,
    /// Where the caret should be, as a logical position.
    wanted: Option<TextPoint>,
    /// Last position the engine confirmed.
    stable: Option<TextPoint>,
    /// After joining paragraphs: bytes of the joined one, counted from the end.
    join_tail: Option<u32>,
    /// Presses and carets the engine was asked about and has not answered.
    presses: u32,
    lookups: u32,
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
    /// Formatting switched at the caret for the text typed next.
    pending: Option<Pending>,
    /// Milliseconds of the clock the shell last passed in.
    now: u64,
    /// The next change of the surface deletes text nobody selected.
    erasing: bool,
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

    /// True while edits are on their way or the paragraph is being looked up.
    pub fn is_busy(&self) -> bool {
        self.unacked > 0 || self.settling || self.suspended || !self.ahead().is_empty()
    }

    /// Text typed before the engine placed the first caret, such as right after opening.
    /// The surface keeps it, and it goes in at that caret.
    pub fn ahead(&self) -> &str {
        if self.window.is_none() {
            &self.text
        } else {
            ""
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

    /// The time now, in milliseconds. A pause ends a typing run.
    pub fn tick(&mut self, now_ms: u64) {
        self.now = now_ms;
    }

    /// The browser is about to change the surface. `erasing` when it deletes beside the
    /// caret, with nothing selected: a letter with Backspace, a word with Ctrl.
    pub fn before_input(&mut self, erasing: bool) {
        self.erasing = erasing;
    }

    /// The caret moved without an edit, by arrow key or pointer: typing after it
    /// starts a new undo step.
    pub fn moved(&mut self) {
        self.break_run();
    }

    /// End the typing run, and with it any formatting waiting for the next text.
    fn break_run(&mut self) {
        self.run = None;
        self.pending = None;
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
        let at = at as usize;
        let marker = self.marker_end() as usize;
        self.text
            .split_word_bound_indices()
            .find(|(start, word)| *start < at && at < start + word.len())
            .filter(|(_, word)| word.chars().any(char::is_alphanumeric))
            .map(|(start, word)| (start.max(marker) as u32, (start + word.len()) as u32))
            .filter(|(start, _)| (*start as usize) < at)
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
        let one = edit.start == edit.end && edit.text.graphemes(true).count() == 1 && !lines;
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
        let space = edit.text.chars().all(char::is_whitespace);
        let join = self.run.is_some_and(|run| {
            run.block == edit.block
                && run.end == edit.start
                && self.now.saturating_sub(run.at) <= RUN_PAUSE_MS
                && (space || !run.space)
        });
        self.run = Some(TypingRun {
            block: edit.block,
            end,
            at: self.now,
            space,
        });
        if join || format.is_some() {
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
            bounds: window.bounds,
            caret: window.caret,
            select: self.select,
            read_only: self.settling || self.suspended,
            blocks: self.blocks,
        })
    }

    fn locate(&mut self) -> Vec<Intent> {
        // While edits are on their way the answer would describe an older document.
        // The acknowledgement asks again.
        match self.wanted {
            Some(point) if self.unacked == 0 && !self.suspended && !self.is_composing() => {
                self.lookups = self.lookups.saturating_add(1);
                vec![Intent::Locate(point)]
            }
            _ => Vec::new(),
        }
    }

    /// The surface took focus with no paragraph yet: go to the first one.
    pub fn enter(&mut self) -> Step {
        if self.window.is_some() || self.wanted.is_some() {
            return Step::default();
        }
        // Before the worker is ready this is only remembered, and asked on resume.
        self.wanted = Some(downstream(0, 0));
        self.seek = 1;
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// A press on the page. `asked` when the engine was asked what is there; it is not
    /// while its worker restarts.
    pub fn pressed(&mut self, asked: bool) {
        self.presses = self.presses.saturating_add(u32::from(asked));
    }

    /// Put the caret at a logical position, such as the one under a pointer.
    pub fn place(&mut self, point: TextPoint) -> Step {
        self.presses = self.presses.saturating_sub(1);
        if self.is_composing() {
            if self.window.is_none() {
                // Asked when the composition ends. Its text goes there.
                self.wanted = Some(point);
            }
            return Step::default();
        }
        self.wanted = Some(point);
        self.seek = 0;
        self.join_tail = None;
        self.break_run();
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// The engine placed a caret.
    pub fn located(&mut self, caret: Caret) -> Step {
        self.lookups = self.lookups.saturating_sub(1);
        if self.is_composing() || self.unacked > 0 || self.suspended {
            // Stale geometry. The composing surface is never replaced.
            return Step::default();
        }
        if !self.ahead().is_empty() && (self.lookups > 0 || self.presses > 0) {
            // A later press says where the text goes.
            return Step::default();
        }
        if let Some(tail) = self.join_tail.take() {
            let length = u32::try_from(caret.text.len()).unwrap_or(u32::MAX);
            let target = length.saturating_sub(tail);
            if target != caret.point.byte {
                self.wanted = Some(downstream(caret.point.block, target));
                return Step {
                    intents: self.locate(),
                    ..Step::default()
                };
            }
        }
        let ahead = if self.window.is_none() {
            std::mem::take(&mut self.text)
        } else {
            String::new()
        };
        if self.window.is_none() || self.block != caret.point.block || self.text != caret.text {
            self.epoch = self.epoch.wrapping_add(1);
        }
        let index = GraphemeIndex::new(&caret.text);
        let at = index.snap_utf8(caret.point.byte, Snap::Back).utf16;
        if self.block != caret.point.block {
            self.break_run();
        }
        self.text.clone_from(&caret.text);
        self.block = caret.point.block;
        self.blocks = caret.blocks;
        self.runs.clone_from(&caret.runs);
        self.list = caret.list;
        self.select = (at, at);
        self.wanted = Some(caret.point);
        self.stable = Some(caret.point);
        self.settling = false;
        self.seek = 0;
        self.window = Some(caret);
        if ahead.is_empty() {
            Step::render()
        } else {
            self.insert(ahead, (at, at))
        }
    }

    /// The engine could not place a caret at the wanted position.
    pub fn locate_failed(&mut self, code: WebErrorCode) -> Step {
        self.lookups = self.lookups.saturating_sub(1);
        if self.is_composing() || self.suspended {
            return Step::default();
        }
        self.join_tail = None;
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
            self.window = None;
            self.stable = None;
            self.wanted = None;
            self.text.clear();
        }
        let mut step = self.no_place();
        step.render = true;
        if code == WebErrorCode::Limit {
            step.notice = Some(Notice::TooLong);
        }
        step
    }

    /// There is no text under the pointer.
    pub fn missed(&mut self) -> Step {
        self.presses = self.presses.saturating_sub(1);
        if self.wanted.is_none() {
            return self.no_place();
        }
        // The caret stays, or is on its way. One that waited for this press did not go in.
        let again = !self.ahead().is_empty() && self.lookups == 0 && self.presses == 0;
        Step {
            intents: if again { self.locate() } else { Vec::new() },
            ..Step::default()
        }
    }

    /// What was typed ahead of a first caret that nobody is asking for is kept for the
    /// user to decide, not left where nobody sees it.
    fn no_place(&mut self) -> Step {
        let asking = self.wanted.is_some() || self.presses > 0;
        if asking || self.is_composing() || self.ahead().is_empty() {
            return Step::default();
        }
        // Said once, and not again for every letter that joins it.
        let news = self.draft.is_none();
        let ahead = std::mem::take(&mut self.text);
        self.draft.get_or_insert_with(String::new).push_str(&ahead);
        Step {
            render: true,
            notice: news.then_some(Notice::Conflict),
            ..Step::default()
        }
    }

    /// The surface holds this, and there is no caret yet.
    fn type_ahead(&mut self, value: &str) -> Step {
        value.clone_into(&mut self.text);
        self.no_place()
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

    fn can_edit(&self) -> bool {
        self.window.is_some() && !self.settling && !self.suspended
    }

    fn settle(&mut self, outcome: Outcome, value: &str, select: (u32, u32)) -> Step {
        match outcome {
            // A caret that came while this was composed was dropped: ask for it again.
            // There is no paragraph yet that could have changed under it.
            _ if self.window.is_none() && !self.is_composing() => {
                let step = self.type_ahead(value);
                Step {
                    intents: self.locate(),
                    ..step
                }
            }
            Outcome::Ignore => Step::default(),
            Outcome::Commit { edit, .. } => {
                if !self.can_edit() {
                    // A composition ended with nowhere to go. Its text is kept.
                    if !edit.text.is_empty() {
                        self.draft = Some(edit.text);
                    }
                    return Step {
                        // The paragraph is looked up again now that nothing composes.
                        intents: self.locate(),
                        render: true,
                        notice: Some(Notice::Conflict),
                        ..Step::default()
                    };
                }
                let inserted = u32::try_from(edit.text.len()).unwrap_or(u32::MAX);
                self.shift_marks(edit.start, edit.end, inserted);
                value.clone_into(&mut self.text);
                self.select = select;
                let (_, byte) = self.bytes(select.1, select.1);
                self.wanted = Some(downstream(self.block, byte));
                self.epoch = self.epoch.wrapping_add(1);
                self.unacked = self.unacked.saturating_add(1);
                // The engine turns a line ending into a new paragraph, so what this
                // one holds afterwards is read back from it.
                let breaks = edit.text.contains(['\n', '\r']);
                self.settling |= breaks;
                if breaks {
                    self.break_run();
                }
                let erased = std::mem::take(&mut self.erasing)
                    && edit.text.is_empty()
                    && edit.start < edit.end;
                let command = if erased {
                    // A picture that stands there was not selected either: it stays.
                    self.break_run();
                    Command::Doc(DocEdit::Erase {
                        block: self.block,
                        start: edit.start,
                        end: edit.end,
                    })
                } else {
                    self.typed(TextEdit {
                        block: self.block,
                        ..edit
                    })
                };
                Step {
                    intents: vec![Intent::Edit(command)],
                    render: breaks,
                    ..Step::default()
                }
            }
            Outcome::Conflict { draft, .. } => {
                // The draft stays outside the engine until the user decides.
                self.draft = Some(draft);
                Step {
                    intents: self.locate(),
                    render: true,
                    notice: Some(Notice::Conflict),
                    ..Step::default()
                }
            }
        }
    }

    pub fn composition_start(&mut self) {
        self.reconciler.start(&self.text, self.epoch);
    }

    /// An `input` event with the surface's whole value and its selection.
    pub fn input(&mut self, value: &str, select: (u32, u32)) -> Step {
        if !self.is_composing() && self.window.is_none() {
            // No caret yet: the surface keeps the text until there is one.
            return self.type_ahead(value);
        }
        if !self.is_composing() && !self.can_edit() {
            // Typing waits for the paragraph: the surface goes back to what is known.
            return Step::render();
        }
        let outcome = self.reconciler.input(value, &self.text);
        self.settle(outcome, value, select)
    }

    pub fn composition_end(&mut self, value: &str, select: (u32, u32)) -> Step {
        let outcome = self
            .reconciler
            .end(value, &self.text, self.epoch, is_rtl_text(value));
        self.settle(outcome, value, select)
    }

    /// Focus left the surface. An open composition ends with what is visible.
    pub fn blur(&mut self, value: &str, select: (u32, u32)) -> Step {
        let outcome = self
            .reconciler
            .blur(value, &self.text, self.epoch, is_rtl_text(value));
        self.settle(outcome, value, select)
    }

    fn send(&mut self, commands: Vec<Command>) -> Vec<Intent> {
        self.unacked = self
            .unacked
            .saturating_add(u32::try_from(commands.len()).unwrap_or(u32::MAX));
        commands.into_iter().map(Intent::Edit).collect()
    }

    /// Format the selected range. A collapsed selection has nothing to format.
    pub fn format(&mut self, patch: FormatPatch, select: (u32, u32)) -> Step {
        if self.is_composing() || !self.can_edit() || patch.is_empty() {
            return Step::default();
        }
        let (start, end) = self.bytes(select.0, select.1);
        if start == end {
            return Step::handled();
        }
        let cleared = patch.bold == Some(false)
            && patch.italic == Some(false)
            && patch.underline == Some(false);
        let mut step = self.format_bytes(start, end, patch, select);
        if cleared {
            step.notice = Some(Notice::Cleared);
        }
        step
    }

    fn format_bytes(
        &mut self,
        start: u32,
        end: u32,
        patch: FormatPatch,
        select: (u32, u32),
    ) -> Step {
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
        // The whole document may change, so the paragraph is looked up again.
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
        if self.is_composing() || self.suspended || self.window.is_none() {
            return Step::default();
        }
        self.history(DocEdit::Undo)
    }

    pub fn redo(&mut self) -> Step {
        if self.is_composing() || self.suspended || self.window.is_none() {
            return Step::default();
        }
        self.history(DocEdit::Redo)
    }

    /// A key pressed on the surface, with its selection in UTF-16 units.
    pub fn key(&mut self, key: Key, select: (u32, u32)) -> Step {
        // An input method owns every key while it composes.
        if self.is_composing() || self.window.is_none() {
            return Step::default();
        }
        // Outside a list, Tab is the page's: it moves focus, even while settling.
        if matches!(key, Key::Indent | Key::Outdent) && self.list.is_none() {
            return Step::default();
        }
        if !self.can_edit() {
            return Step::handled();
        }
        let (start, end) = self.bytes(select.0, select.1);
        let collapsed = start == end;
        let length = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
        let step = match key {
            Key::Bold => self.toggle(marks::BOLD, select),
            Key::Italic => self.toggle(marks::ITALIC, select),
            Key::Underline => self.toggle(marks::UNDERLINE, select),
            Key::Undo => self.undo(),
            Key::Redo => self.redo(),
            // Enter in an empty list item, or Backspace at the start of one, ends the
            // list there instead, as in Word.
            Key::Enter if collapsed && self.list.is_some() && length == self.marker_end() => {
                self.list_edit(None, start)
            }
            Key::Backspace if collapsed && self.list.is_some() && start <= self.marker_end() => {
                self.list_edit(None, start)
            }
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
            Key::Enter => {
                let block = self.block;
                let mut commands = Vec::new();
                if !collapsed {
                    commands.push(Command::Text(TextEdit {
                        block,
                        start,
                        end,
                        text: String::new(),
                    }));
                    self.text.replace_range(start as usize..end as usize, "");
                    self.shift_marks(start, end, 0);
                }
                commands.push(Command::Doc(DocEdit::Split {
                    block,
                    offset: start,
                }));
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
                    self.wanted = Some(downstream(self.block, 0));
                } else {
                    // The rest of the paragraph is the new one, and the caret leads it.
                    self.text.drain(..start as usize);
                    self.shift_marks(0, start, 0);
                    self.block = block.saturating_add(1);
                    self.blocks = self.blocks.saturating_add(1);
                    self.select = (0, 0);
                    self.wanted = Some(downstream(self.block, 0));
                }
                self.epoch = self.epoch.wrapping_add(1);
                let intents = self.send(commands);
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
            Key::Up if collapsed && start == 0 && self.block > 0 => {
                self.seek = -1;
                self.wanted = Some(end_of(self.block - 1));
                Step {
                    intents: self.locate(),
                    handled: true,
                    ..Step::default()
                }
            }
            Key::Down if collapsed && start == length => {
                // Past the last paragraph the engine says so, and the caret stays.
                self.seek = 1;
                self.wanted = Some(downstream(self.block.saturating_add(1), 0));
                Step {
                    intents: self.locate(),
                    handled: true,
                    ..Step::default()
                }
            }
            Key::Backspace | Key::Up | Key::Down => Step::default(),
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
        if !idle {
            return Step::default();
        }
        self.unacked = 0;
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// The engine refused an edit. The document is as it was before it, so what the
    /// surface assumed is thrown away and read again.
    pub fn rejected(&mut self, code: WebErrorCode) -> Step {
        self.unacked = 0;
        self.break_run();
        self.join_tail = None;
        self.seek = 0;
        self.epoch = self.epoch.wrapping_add(1);
        self.settling = self.window.is_some();
        self.wanted = self.stable.or(self.wanted);
        Step {
            intents: self.locate(),
            render: true,
            // Nothing left to undo or redo is not worth a message.
            notice: (code != WebErrorCode::Conflict).then_some(Notice::Rejected),
            ..Step::default()
        }
    }

    /// The worker stopped and is being restarted. Geometry is void. A composition in
    /// progress stays in the surface, outside the worker.
    pub fn suspend(&mut self) -> Step {
        if self.suspended {
            return Step::default();
        }
        self.suspended = true;
        self.unacked = 0;
        self.break_run();
        self.join_tail = None;
        self.seek = 0;
        self.epoch = self.epoch.wrapping_add(1);
        // Nothing asked of the old worker is answered.
        self.presses = 0;
        self.lookups = 0;
        Step {
            render: true,
            ..self.no_place()
        }
    }

    /// The worker is back with every acknowledged edit replayed. The caret returns
    /// to its logical position.
    pub fn resume(&mut self) -> Step {
        if !self.suspended {
            return Step::default();
        }
        self.suspended = false;
        self.settling = self.window.is_some();
        Step {
            intents: self.locate(),
            render: true,
            ..Step::default()
        }
    }

    /// Drop the kept draft without applying it.
    pub fn discard_draft(&mut self) -> Step {
        self.draft = None;
        Step::render()
    }

    /// Apply the kept draft at the selection, as one edit, after the user confirmed.
    pub fn apply_draft(&mut self, select: (u32, u32)) -> Step {
        if self.is_composing() || !self.can_edit() || self.unacked > 0 {
            return Step::default();
        }
        let Some(draft) = self.draft.take() else {
            return Step::default();
        };
        self.insert(draft, select)
    }

    /// Put text the surface does not show yet at the selection, as one edit.
    fn insert(&mut self, text: String, select: (u32, u32)) -> Step {
        self.break_run();
        let (start, end) = self.bytes(select.0, select.1);
        self.text.replace_range(start as usize..end as usize, &text);
        let inserted = u32::try_from(text.len()).unwrap_or(u32::MAX);
        self.shift_marks(start, end, inserted);
        let byte = start.saturating_add(inserted);
        let at = GraphemeIndex::new(&self.text)
            .snap_utf8(byte, Snap::Forward)
            .utf16;
        self.select = (at, at);
        self.wanted = Some(downstream(self.block, byte));
        self.epoch = self.epoch.wrapping_add(1);
        // A line ending makes a new paragraph, so what this one holds is read back.
        self.settling |= text.contains(['\n', '\r']);
        let intents = self.send(vec![Command::Text(TextEdit {
            block: self.block,
            start,
            end,
            text,
        })]);
        Step {
            intents,
            handled: true,
            render: true,
            ..Step::default()
        }
    }
}
