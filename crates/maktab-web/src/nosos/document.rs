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

use crate::graphemes::{GraphemeIndex, Snap};
use crate::overlay::{is_rtl_text, Outcome, Reconciler};
use maktab_protocol::web::frame::{Caret, Command, DocEdit, FormatPatch, TextEdit};
use maktab_protocol::web::patch::{Affinity, TextPoint};
use maktab_protocol::web::WebErrorCode;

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
    /// The paragraph as the surface holds it, with every committed edit applied.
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
    /// Direction to keep looking in when a block cannot hold a caret.
    seek: i8,
    /// A composition that could not be applied, kept for the user to review.
    draft: Option<String>,
    /// Blocks in the document, as of the last caret and the edits since.
    blocks: u32,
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
        self.unacked > 0 || self.settling || self.suspended
    }

    pub fn draft(&self) -> Option<&str> {
        self.draft.as_deref()
    }

    pub fn wanted(&self) -> Option<TextPoint> {
        self.wanted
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

    fn locate(&self) -> Vec<Intent> {
        // While edits are on their way the answer would describe an older document.
        // The acknowledgement asks again.
        match self.wanted {
            Some(point) if self.unacked == 0 && !self.suspended && !self.is_composing() => {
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

    /// Put the caret at a logical position, such as the one under a pointer.
    pub fn place(&mut self, point: TextPoint) -> Step {
        if self.is_composing() {
            return Step::default();
        }
        self.wanted = Some(point);
        self.seek = 0;
        self.join_tail = None;
        Step {
            intents: self.locate(),
            ..Step::default()
        }
    }

    /// The engine placed a caret.
    pub fn located(&mut self, caret: Caret) -> Step {
        if self.is_composing() || self.unacked > 0 || self.suspended {
            // Stale geometry. The composing surface is never replaced.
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
        if self.window.is_none() || self.block != caret.point.block || self.text != caret.text {
            self.epoch = self.epoch.wrapping_add(1);
        }
        let index = GraphemeIndex::new(&caret.text);
        let at = index.snap_utf8(caret.point.byte, Snap::Back).utf16;
        self.text.clone_from(&caret.text);
        self.block = caret.point.block;
        self.blocks = caret.blocks;
        self.select = (at, at);
        self.wanted = Some(caret.point);
        self.stable = Some(caret.point);
        self.settling = false;
        self.seek = 0;
        self.window = Some(caret);
        Step::render()
    }

    /// The engine could not place a caret at the wanted position.
    pub fn locate_failed(&mut self, code: WebErrorCode) -> Step {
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
        }
        Step {
            render: true,
            notice: (code == WebErrorCode::Limit).then_some(Notice::TooLong),
            ..Step::default()
        }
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
                Step {
                    intents: vec![Intent::Edit(Command::Text(TextEdit {
                        block: self.block,
                        ..edit
                    }))],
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
        self.select = select;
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

    fn history(&mut self, edit: DocEdit) -> Step {
        // The whole document may change, so the paragraph is looked up again.
        self.settling = true;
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
        if !self.can_edit() {
            return Step::handled();
        }
        let (start, end) = self.bytes(select.0, select.1);
        let collapsed = start == end;
        let length = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
        let on = |bold, italic, underline| FormatPatch {
            bold,
            italic,
            underline,
        };
        match key {
            Key::Bold => self.format(on(Some(true), None, None), select),
            Key::Italic => self.format(on(None, Some(true), None), select),
            Key::Underline => self.format(on(None, None, Some(true)), select),
            Key::Undo => self.undo(),
            Key::Redo => self.redo(),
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
                }
                commands.push(Command::Doc(DocEdit::Split {
                    block,
                    offset: start,
                }));
                // The rest of the paragraph is the new one, and the caret leads it.
                self.text.drain(..start as usize);
                self.block = block.saturating_add(1);
                self.blocks = self.blocks.saturating_add(1);
                self.select = (0, 0);
                self.wanted = Some(downstream(self.block, 0));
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
        }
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
        self.join_tail = None;
        self.seek = 0;
        self.epoch = self.epoch.wrapping_add(1);
        Step::render()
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
        let (start, end) = self.bytes(select.0, select.1);
        self.text
            .replace_range(start as usize..end as usize, &draft);
        let byte = start.saturating_add(u32::try_from(draft.len()).unwrap_or(u32::MAX));
        let at = GraphemeIndex::new(&self.text)
            .snap_utf8(byte, Snap::Forward)
            .utf16;
        self.select = (at, at);
        self.wanted = Some(downstream(self.block, byte));
        self.epoch = self.epoch.wrapping_add(1);
        let intents = self.send(vec![Command::Text(TextEdit {
            block: self.block,
            start,
            end,
            text: draft,
        })]);
        Step {
            intents,
            handled: true,
            render: true,
            ..Step::default()
        }
    }
}
