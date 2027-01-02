//! The one ordered queue for everything the user does to a sheet.
//!
//! Text is never queued key by key. The cell editor takes the focus inside the key press
//! that starts it, so the browser itself delivers every character, accent, input method
//! and paste to it. What queues is finished steps: an entry, a move, a click, a command.
//! Each step keeps its place from the moment it happened, and runs once the sheet is in
//! the state it depends on. Most steps need nothing from the worker and run at once.
//!
//! An open editor always comes after every queued step. It belongs to the cell that is
//! active when the queue is empty.

use super::formula_bar::{EditBase, Entry, FormulaBarState};
use super::grid::{GridKeyOutcome, JadawelGridState};
use maktab_protocol::web::frame::MAX_COMMAND_TEXT_BYTES;
pub use maktab_protocol::web::sheet::MAX_PASTED_CELLS;
use maktab_protocol::web::sheet::{
    paste_cells, paste_range, CellRef, CivilDate, GridEdit, GridNavDirection, GridViewport,
    SheetId, SheetRange,
};
use maktab_protocol::web::LocalFormat;
use std::collections::{BTreeSet, VecDeque};

/// More steps than this are refused, and the user is told. Nothing is dropped silently.
pub const MAX_QUEUED_STEPS: usize = 4096;

/// One key press on the grid or in the cell editor.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SheetKey {
    pub key: String,
    /// Ctrl or Cmd as a shortcut. False for AltGr, which types a character.
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub composing: bool,
    /// Alt is the Mac Option key, which types characters and is never a menu key.
    pub option_types: bool,
}

impl SheetKey {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            ..Self::default()
        }
    }

    pub fn ctrl(key: &str) -> Self {
        Self {
            ctrl: true,
            ..Self::new(key)
        }
    }

    pub fn shift(mut self) -> Self {
        self.shift = true;
        self
    }

    /// Whether the browser turns this key into text, at once or later: a character, the
    /// two-letter Arabic `لا` key, an accent key or an input method. Names of other keys,
    /// such as `ArrowUp`, are plain ASCII words.
    pub fn types_text(&self) -> bool {
        if self.ctrl {
            return false;
        }
        if self.composing || matches!(self.key.as_str(), "Dead" | "Process") {
            return true;
        }
        let mut chars = self.key.chars();
        match (chars.next(), chars.next()) {
            // Alt with a Latin letter is a menu key. Option on a Mac types any character,
            // also one such as `@` or `[` on some layouts.
            (Some(c), None) => !c.is_control() && (!self.alt || self.option_types || !c.is_ascii()),
            _ => !self.key.is_ascii(),
        }
    }

    /// Undo, Redo or Fill, if this is the shortcut of one.
    fn history_or_fill(&self) -> Option<DroppedStep> {
        if !self.ctrl {
            return None;
        }
        match self.key.as_str() {
            "z" | "Z" if self.shift => Some(DroppedStep::Redo),
            "z" | "Z" => Some(DroppedStep::Undo),
            "y" | "Y" => Some(DroppedStep::Redo),
            "d" | "D" | "r" | "R" => Some(DroppedStep::Fill),
            _ => None,
        }
    }

    fn is_arrow(&self) -> bool {
        matches!(
            self.key.as_str(),
            "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight"
        )
    }

    /// Whether the grid uses this key. Browser shortcuts are left alone.
    fn is_for_grid(&self, editable: bool) -> bool {
        if self.alt {
            return false;
        }
        if self.ctrl {
            return match self.key.as_str() {
                "z" | "Z" | "y" | "Y" | "d" | "D" | "r" | "R" => editable,
                "Home" | "End" | "+" | "=" | "-" | "0" => true,
                _ => self.is_arrow(),
            };
        }
        match self.key.as_str() {
            "F9" | "Delete" | "Backspace" => editable,
            "Home" | "End" | "Tab" | "Enter" | "PageUp" | "PageDown" => true,
            _ => self.is_arrow(),
        }
    }
}

/// Something the user did to the sheet, other than typing text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetInput {
    Key(SheetKey),
    /// A toolbar button, named by its keyboard shortcut.
    Command(SheetKey),
    /// Go to a cell on the active sheet, or on the named one (where a refused entry was).
    Select {
        sheet: Option<SheetId>,
        row: u32,
        col: u32,
        extend: bool,
    },
    /// A click on the picture. Only the worker knows which cell is there. It takes its
    /// turn like a key: it lands in the view the steps before it leave on screen.
    /// `x` and `y` are from the top left corner of a picture that was `width` wide.
    Click {
        x: i32,
        y: i32,
        width: u32,
        extend: bool,
    },
    Sheet(SheetId),
    /// Text with tabs or lines, pasted on the grid: it fills a block from the active cell,
    /// one cell for each tab-separated field, as in Excel.
    Paste(String),
    /// Place a read after all prior navigation, entries and worker acknowledgements.
    Copy(u32),
    Save(LocalFormat),
    ExportCsv(SheetId),
    /// The save or export that was asked about, after the user agreed to leave out the
    /// entries that were not made, and to save results that may be out of date, if `stale` is
    /// the fingerprint of the workbook with them.
    Agreed {
        save: Box<SheetInput>,
        stale: Option<[u8; 32]>,
        /// How many edits had been sent when the same save went through without this answer.
        saved_at: Option<u32>,
    },
}

impl SheetInput {
    /// The format of the file a save or an export makes.
    fn saves(&self) -> Option<LocalFormat> {
        match self {
            Self::Save(format) => Some(*format),
            Self::ExportCsv(_) => Some(LocalFormat::Csv),
            Self::Agreed { save, .. } => save.saves(),
            _ => None,
        }
    }

    /// Whether this waiting step changes the sheet. A move, a click or a save does not.
    fn is_edit(&self) -> bool {
        match self {
            Self::Paste(_) => true,
            Self::Key(k) | Self::Command(k) => {
                k.history_or_fill().is_some()
                    || !k.ctrl && matches!(k.key.as_str(), "Delete" | "Backspace" | "F9")
            }
            _ => false,
        }
    }
}

/// Whether pasted text is a block of cells rather than text for one cell.
pub fn is_cell_block(text: &str) -> bool {
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    body.contains(['\t', '\n', '\r'])
}

/// Decode a clipboard block for callers that need its rows. The queue itself
/// only measures the fields and keeps the original text until acknowledgement.
pub fn paste_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for cell in paste_cells(text) {
        if cell.col == 0 {
            rows.push(Vec::new());
        }
        rows[cell.row as usize].push(cell.value());
    }
    rows
}

/// What the shell must do after an input, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetEffect {
    /// Nothing to do now, but the sheet used the input, so the browser must not.
    Held,
    /// Show the new active cell and send the viewport.
    Sync,
    Ask(NavRequest),
    AskClick(ClickRequest),
    Apply(GridEdit),
    Copy(u32),
    /// Give the open cell editor the focus.
    FocusEditor,
    FocusGrid,
    /// The draft was changed here, not by the browser. Show it, with the caret at its end.
    ShowDraft,
    Save(LocalFormat),
    ExportCsv(SheetId),
    /// Say that the open cell has to be finished first. Its draft stays open.
    FinishFirst,
    /// Say that the sheet is still busy. The input was not taken.
    Busy,
    /// No part of the clipboard block was applied.
    PasteRefused,
    TableLimit,
    TableRefused,
    /// Say what was dropped, because an entry before it waits for the user.
    Dropped(Dropped),
}

fn save_now(save: &SheetInput, out: &mut Vec<SheetEffect>) {
    match save {
        SheetInput::Save(format) => out.push(SheetEffect::Save(*format)),
        SheetInput::ExportCsv(sheet) => out.push(SheetEffect::ExportCsv(*sheet)),
        _ => {}
    }
}

/// Waiting steps that were dropped because an edit before them was not made.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Dropped {
    /// The entry that waits for the user now, unless the edit was not an entry.
    pub entry: Option<CellRef>,
    /// A save or an export.
    pub save: bool,
    /// How many of each: they would have acted on an older edit or on the old contents.
    pub undo: usize,
    pub redo: usize,
    pub fill: usize,
}

#[derive(Clone, Copy)]
enum DroppedStep {
    Undo,
    Redo,
    Fill,
}

impl Dropped {
    /// How many steps were dropped, without saves and exports.
    pub fn steps(&self) -> usize {
        self.undo + self.redo + self.fill
    }

    fn count(&mut self, step: DroppedStep) {
        *match step {
            DroppedStep::Undo => &mut self.undo,
            DroppedStep::Redo => &mut self.redo,
            DroppedStep::Fill => &mut self.fill,
        } += 1;
    }
}

/// A save or an export that was dropped, until the user has seen it or has saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotSaved {
    /// The entry before it that was not made, unless it was another edit.
    pub entry: Option<CellRef>,
    /// The user has discarded that entry since.
    pub discarded: bool,
    format: LocalFormat,
}

/// Why an entry was not made.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefusedWhy {
    /// It was typed before the user could see that the cell holds something.
    CellHoldsSomething,
    /// The worker or the supervisor refused it.
    NotAccepted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavKind {
    /// `Ctrl+Arrow`: the data edge.
    Edge { extend: bool },
    /// `Shift+Arrow`: the next cell that grows or shrinks the selection by whole merges.
    Extend { anchor_row: u32, anchor_col: u32 },
}

/// A jump only the worker can resolve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NavRequest {
    pub kind: NavKind,
    pub sheet: SheetId,
    pub from_row: u32,
    pub from_col: u32,
    pub direction: GridNavDirection,
    pub nav_epoch: u32,
    pub nav_seq: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClickRequest {
    pub id: u32,
    pub viewport: GridViewport,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug)]
enum Step {
    Input(SheetInput),
    Entry(Entry),
    /// An edit that was not sent because the worker refused one before it.
    Resend(GridEdit),
    /// The worker is asked once the click is first in line and the view is known.
    Click {
        ask: ClickRequest,
        /// Where it was from the left, on a picture that was this wide.
        clicked: (i32, u32),
        asked: bool,
        extend: bool,
        /// The worker's answer: the cell, or nothing there.
        cell: Option<Option<(u32, u32)>>,
    },
}

impl Step {
    /// Whether this waiting step changes the sheet.
    fn is_edit(&self) -> bool {
        match self {
            Self::Entry(entry) => !entry.is_untouched(),
            Self::Resend(_) => true,
            Self::Input(input) => input.is_edit(),
            Self::Click { .. } => false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Jump {
    request: NavRequest,
    asked: bool,
}

/// A confirmation belongs to one worker view, even across a round trip to the same cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TableSelection {
    pub source: SheetRange,
    epoch: u32,
    seq: u64,
    before: [u8; 32],
}

/// Steps that have not run yet, and what they wait for.
#[derive(Clone, Debug, Default)]
pub struct SheetQueue {
    steps: VecDeque<Step>,
    jump: Option<Jump>,
    clicks: u32,
    /// An edit was sent and the sheet after it is not known yet.
    edits_pending: bool,
    /// A confirmed move has no retry draft. Suppress duplicate paste until its answer.
    moving: bool,
    creating_table: bool,
    /// How many edits were sent. A key that could have been one and did nothing is not counted.
    edits_sent: u32,
    /// The edit can add or remove merged cells.
    layout_pending: bool,
    /// Edits cannot be sent: the user has to decide about earlier ones first.
    stalled: bool,
    /// How many more edits the worker takes now, if known. More wait in line.
    edit_room: Option<usize>,
    /// The worker refused to describe the view of this navigation number.
    view_failed: Option<u64>,
    /// The view asked for and not answered yet. One at a time: a newer one is asked for
    /// when it is answered.
    view_asked: Option<GridViewport>,
    /// Scroll revision captured when `view_asked` was sent.
    view_asked_scroll_rev: Option<u64>,
    /// Scroll revision carried by the most recently answered viewport before `on_patch`.
    view_last_answered_scroll_rev: Option<u64>,
    view_again: bool,
    /// Entries that were not made, kept for the user to correct.
    refused: VecDeque<((CellRef, String), RefusedWhy)>,
    /// The save or export that waits for the user's answer: it would leave out entries, or
    /// write results that may be out of date. Then the second is the fingerprint of the
    /// workbook with these results.
    asked_save: Option<(SheetInput, Option<[u8; 32]>)>,
    /// How many saves and exports were asked for, and how often one led to the question.
    saves: u32,
    questions: u32,
    not_saved: Option<NotSaved>,
    /// The user is in another field, a dialog or a button: a late answer must not take
    /// the focus from there.
    focus_elsewhere: bool,
}

impl SheetQueue {
    pub(super) fn take_answered_scroll_rev(&mut self) -> Option<u64> {
        self.view_last_answered_scroll_rev.take()
    }

    pub(super) fn has_pending_view(&self) -> bool {
        self.view_asked.is_some() || self.view_again
    }
}

impl JadawelGridState {
    /// The worker's description of the sheet is complete and includes every edit.
    fn is_current(&self) -> bool {
        self.queue.jump.is_none()
            && !self.queue.edits_pending
            && self.patch.as_ref().is_some_and(|p| {
                p.sheet == self.active_sheet
                    && p.nav_epoch == self.nav_epoch
                    && p.nav_seq == self.nav_seq
            })
    }

    /// The sheet is as well known as it will get. Without a description, moves go on from
    /// the cell the shell shows.
    fn is_known(&self) -> bool {
        self.is_current()
            || (self.queue.jump.is_none()
                && !self.queue.edits_pending
                && self.queue.view_failed == Some(self.nav_seq))
    }

    /// Single steps on a sheet without merged cells need nothing from the worker.
    fn can_step(&self) -> bool {
        self.is_known()
            || (!self.queue.layout_pending
                && self
                    .patch
                    .as_ref()
                    .is_some_and(|p| p.sheet == self.active_sheet && !p.has_merges))
    }

    fn is_ready(&self, step: &Step) -> bool {
        if self.queue.jump.is_some() {
            return false;
        }
        match step {
            Step::Entry(entry) => {
                if entry.is_untouched() {
                    self.can_step()
                } else if entry.needs_contents() {
                    self.may_send() && self.is_current()
                } else {
                    self.may_send() && self.can_step()
                }
            }
            Step::Click { cell, extend, .. } => {
                cell.is_some() && (!extend && !self.queue.layout_pending || self.can_step())
            }
            Step::Resend(_) => self.may_send(),
            Step::Input(input) => match input {
                SheetInput::Key(k) | SheetInput::Command(k) => {
                    let single = match k.key.as_str() {
                        "Delete" | "Backspace" => self.may_send(),
                        "Tab" | "Enter" | "Home" | "End" | "+" | "=" | "-" | "0" => {
                            !(k.ctrl && k.key == "End")
                        }
                        _ => k.is_arrow() && !k.ctrl && !self.end_mode,
                    };
                    if single {
                        self.can_step()
                    } else {
                        self.is_known() && self.may_send()
                    }
                }
                SheetInput::Select { extend, .. } => {
                    !extend && !self.queue.layout_pending || self.can_step()
                }
                SheetInput::Sheet(_) | SheetInput::Click { .. } => true,
                SheetInput::Paste(_) => self.can_step() && self.may_send(),
                SheetInput::Copy(_) => self.is_known(),
                SheetInput::Save(_) | SheetInput::ExportCsv(_) | SheetInput::Agreed { .. } => {
                    self.is_known() && !self.queue.stalled
                }
            },
        }
    }

    /// An edit can be sent now: none waits for the user's choice, and the worker has room.
    fn may_send(&self) -> bool {
        !self.queue.stalled && self.queue.edit_room != Some(0)
    }

    /// How many more edits the worker takes now. Edits beyond that wait in line.
    pub fn set_edit_room(&mut self, room: usize) {
        self.queue.edit_room = Some(room);
    }

    /// Nothing the user did is waiting, and the worker's view includes all of it.
    pub fn is_settled(&self) -> bool {
        self.queue.steps.is_empty()
            && self.queue.view_asked.is_none()
            && !self.queue.view_again
            && self.is_current()
    }

    /// A view, a jump or a click was asked about and the worker has not answered yet.
    pub fn is_asking(&self) -> bool {
        self.queue.view_asked.is_some()
            || self.queue.jump.is_some_and(|jump| jump.asked)
            || self.queue.steps.iter().any(|step| {
                matches!(
                    step,
                    Step::Click {
                        asked: true,
                        cell: None,
                        ..
                    }
                )
            })
    }

    /// Steps that have not run yet, or a jump the worker has not answered.
    pub fn is_waiting(&self) -> bool {
        !self.queue.steps.is_empty() || self.queue.jump.is_some()
    }

    /// Entries and edits that are not in the sheet yet, or typing that is not finished. Moves
    /// and clicks that wait do not count: nothing is lost with them.
    pub fn has_unfinished_input(&self, formula: &FormulaBarState) -> bool {
        self.queue.steps.iter().any(Step::is_edit)
            || self.queue.edits_pending
            || !self.queue.refused.is_empty()
            || formula.is_changed()
    }

    /// Handle one input. An empty result means it is not for the sheet.
    pub fn input(
        &mut self,
        formula: &mut FormulaBarState,
        input: SheetInput,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let mut out = Vec::new();
        if input.saves().is_some() {
            self.queue.saves = self.queue.saves.wrapping_add(1);
        }
        if let SheetInput::Key(key) = &input {
            if key.types_text() {
                return self.start_typing(formula);
            }
            if formula.editing && matches!(key.key.as_str(), "Enter" | "Tab" | "Escape") {
                return self.editor_key(formula, key, (u32::MAX, u32::MAX), date);
            }
            if key.key == "F2" && !key.ctrl && !key.alt {
                return self.edit_contents(formula, true);
            }
            if !formula.editing
                && key.key == "Tab"
                && !key.ctrl
                && !key.alt
                && self.tab_exits_grid(key.shift)
            {
                return out;
            }
            if !key.is_for_grid(self.is_editable()) {
                return out;
            }
        }
        if self.queue.stalled && !self.queue.edits_pending {
            // Earlier edits wait for the user's choice. Saving now is refused, and says so.
            if input.saves().is_some() {
                let mut out = Vec::new();
                self.run_input(input, date, &mut out);
                return out;
            }
        }
        // A delayed read cannot silently switch to a newer destination.
        if !matches!(input, SheetInput::Copy(_)) {
            self.queue
                .steps
                .retain(|s| !matches!(s, Step::Input(SheetInput::Copy(_))));
        }
        if let SheetInput::Paste(text) = &input {
            if !self.may_type() || text.len() > MAX_COMMAND_TEXT_BYTES {
                return vec![SheetEffect::PasteRefused];
            }
        }
        if formula.editing {
            // Anything but typing ends the open entry first.
            if formula.is_unfinishable() {
                return vec![SheetEffect::FinishFirst];
            }
            if self.is_full(2) {
                return vec![SheetEffect::Busy];
            }
            if let Some(entry) = formula.finish(0, 0) {
                self.queue.steps.push_back(Step::Entry(entry));
            }
        } else if self.is_full(1) {
            return vec![SheetEffect::Busy];
        }
        let step = match input {
            SheetInput::Click {
                x,
                y,
                width,
                extend,
            } => {
                self.queue.clicks = self.queue.clicks.wrapping_add(1);
                Step::Click {
                    ask: ClickRequest {
                        id: self.queue.clicks,
                        viewport: self.to_viewport(),
                        x,
                        y,
                    },
                    clicked: (x, width),
                    asked: false,
                    extend,
                    cell: None,
                }
            }
            other => Step::Input(other),
        };
        self.queue.steps.push_back(step);
        if self.queue.view_failed.take().is_some() {
            out.push(SheetEffect::Sync);
        }
        out.extend(self.run(formula, date));
        if out.is_empty() {
            out.push(SheetEffect::Held);
        }
        out
    }

    /// Typing is taken on an editable workbook. Whether the cell it ends in is protected
    /// is known only once the steps and the jump before it have run: the worker then says so.
    fn may_type(&self) -> bool {
        self.summary.as_ref().is_some_and(|s| s.editable)
            && (!self.queue.steps.is_empty() || self.queue.jump.is_some() || !self.is_protected())
    }

    fn is_full(&self, more: usize) -> bool {
        self.queue.steps.len() + more > MAX_QUEUED_STEPS
    }

    /// Open the empty cell editor, or go on in the open one, before the browser delivers
    /// the text of the key that is being pressed.
    pub fn start_typing(&mut self, formula: &mut FormulaBarState) -> Vec<SheetEffect> {
        if !self.may_type() {
            return Vec::new();
        }
        if !formula.editing {
            formula.begin_replace();
        }
        formula.inline_open = true;
        vec![SheetEffect::FocusEditor]
    }

    /// `F2` or a double click: edit what the cell holds. If that is not known yet, typing
    /// goes after it once it arrives.
    pub fn edit_contents(
        &mut self,
        formula: &mut FormulaBarState,
        inline: bool,
    ) -> Vec<SheetEffect> {
        if !self.may_type() {
            return Vec::new();
        }
        if !formula.editing {
            if self.queue.steps.is_empty() && self.is_current() && formula.loaded {
                formula.begin_edit(None, inline);
            } else {
                // In the formula bar the caret was put somewhere in text that is not there
                // yet. Unless the cell turns out to be empty, nothing typed there can be
                // saved without the user seeing it.
                formula.begin_pending(inline, !inline);
            }
        }
        if inline {
            formula.inline_open = true;
            vec![SheetEffect::FocusEditor]
        } else {
            vec![SheetEffect::Held]
        }
    }

    /// The formula bar got the focus. If the sheet is still catching up, the bar shows a
    /// cell that is about to change.
    pub fn focus_formula_bar(&mut self, formula: &mut FormulaBarState) -> Vec<SheetEffect> {
        if formula.editing || (self.queue.steps.is_empty() && self.is_current()) {
            return Vec::new();
        }
        self.edit_contents(formula, false)
    }

    /// A key in the open cell editor or formula bar. An empty result leaves it to the
    /// browser. `caret` is the selection in the field, in UTF-16 units.
    pub fn editor_key(
        &mut self,
        formula: &mut FormulaBarState,
        key: &SheetKey,
        caret: (u32, u32),
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        if key.composing || formula.composing || key.alt {
            return Vec::new();
        }
        self.queue.focus_elsewhere = false;
        match key.key.as_str() {
            "Escape" => {
                formula.cancel();
                let mut out = vec![SheetEffect::FocusGrid, SheetEffect::ShowDraft];
                out.extend(self.run(formula, date));
                return out;
            }
            "Enter" | "Tab" => {
                let step = if key.shift { -1 } else { 1 };
                let (rows, cols) = if key.key == "Enter" {
                    (step, 0)
                } else {
                    (0, step)
                };
                if !formula.can_enter() {
                    return vec![SheetEffect::FinishFirst];
                }
                if self.is_full(1) {
                    return vec![SheetEffect::Busy];
                }
                let mut out = vec![SheetEffect::FocusGrid];
                if !formula.editing {
                    // The formula bar had the focus and nothing was typed.
                    formula.begin_replace();
                }
                if let Some(entry) = formula.finish(rows, cols) {
                    self.queue.steps.push_back(Step::Entry(entry));
                }
                out.extend(self.run(formula, date));
                return out;
            }
            _ => {}
        }
        if let EditBase::Pending {
            trim,
            stuck,
            placed,
        } = &mut formula.base
        {
            let moves = matches!(key.key.as_str(), "Home" | "End" | "PageUp" | "PageDown")
                || key.is_arrow();
            let edits_whole = key.ctrl && matches!(key.key.as_str(), "a" | "x" | "y" | "z");
            if key.key == "Backspace" && caret == (0, 0) {
                if formula.draft.is_empty() && !key.ctrl {
                    *trim += 1;
                } else {
                    (*stuck, *placed) = (true, false);
                }
                formula.untouched = false;
                return vec![SheetEffect::Held];
            }
            if moves || edits_whole || (key.ctrl && key.key == "Backspace") {
                // The rest of the text is not here to move or select in. The draft stays
                // open until it is, and the user goes on from there.
                (*stuck, *placed) = (true, false);
                return vec![SheetEffect::Held];
            }
        }
        Vec::new()
    }

    /// Run queued steps, in order, until one has to wait.
    pub fn run(&mut self, formula: &mut FormulaBarState, date: CivilDate) -> Vec<SheetEffect> {
        let mut out = Vec::new();
        loop {
            self.ask_click(&mut out);
            if !self
                .queue
                .steps
                .front()
                .is_some_and(|step| self.is_ready(step))
            {
                break;
            }
            match self.queue.steps.pop_front() {
                Some(Step::Entry(entry)) => self.enter(formula, entry, date, &mut out),
                Some(Step::Click {
                    ask, extend, cell, ..
                }) => {
                    if let Some(Some((row, col))) = cell {
                        self.go_to(Some(ask.viewport.sheet), row, col, extend, &mut out);
                    }
                }
                Some(Step::Resend(edit)) => {
                    self.send(edit, &mut out);
                    formula.loaded = false;
                }
                Some(Step::Input(input)) => {
                    self.run_input(input, date, &mut out);
                    if self.queue.edits_pending {
                        // The edit may have changed what the cell holds.
                        formula.loaded = false;
                    }
                }
                None => break,
            }
            // A finished step may have moved on from the cell an idle editor shows.
            if out.contains(&SheetEffect::Sync) {
                formula.set_active_cell(self.active_cell());
            }
        }
        if self.queue.steps.is_empty()
            && self.is_current()
            && formula.loaded
            && formula.resolve_pending()
        {
            out.push(SheetEffect::ShowDraft);
        }
        out
    }

    /// Ask the worker where the first click in line landed, in the view the steps before it
    /// left. Asked earlier, a slow worker would answer for a picture that is not the one the
    /// click meets.
    fn ask_click(&mut self, out: &mut Vec<SheetEffect>) {
        if self.queue.jump.is_some() || !self.is_known() {
            return;
        }
        let view = self.to_viewport();
        let rtl = self.is_rtl();
        if let Some(Step::Click {
            ask,
            clicked: (x, width),
            asked,
            ..
        }) = self.queue.steps.front_mut()
        {
            if !*asked {
                *asked = true;
                ask.viewport = view;
                // In a window of another size the picture stays at the corner where the sheet
                // starts, and the click can come before the new width is known here, or wait
                // until after it. From that corner it is as far in both.
                ask.x = if rtl {
                    *x + view.width_px as i32 - *width as i32
                } else {
                    *x
                };
                out.push(SheetEffect::AskClick(*ask));
            }
        }
    }

    fn enter(
        &mut self,
        formula: &mut FormulaBarState,
        entry: Entry,
        date: CivilDate,
        out: &mut Vec<SheetEffect>,
    ) {
        formula.set_active_cell(self.active_cell());
        let (rows, cols) = (entry.move_row, entry.move_col);
        if let Some(text) = entry.to_show_first(&formula.committed_raw) {
            if self.queue.steps.is_empty() && !formula.editing && !self.queue.focus_elsewhere {
                formula.begin_edit(Some(&text), false);
                out.extend([SheetEffect::FinishFirst, SheetEffect::ShowDraft]);
                return;
            }
            // The user went on already. The text is kept like an entry the worker refused,
            // and what came after it still goes where it was meant to.
            let at = self.active_cell();
            let why = RefusedWhy::CellHoldsSomething;
            self.queue.refused.push_back(((at, text), why));
            let dropped = self.drop_dependent(Some(at));
            if dropped.save || dropped.steps() > 0 {
                out.push(SheetEffect::Dropped(dropped));
            }
        } else if let Some(raw) = formula.take_entry(entry) {
            let at = self.active_cell();
            self.send(GridEdit::SetInput { at, raw, date }, out);
        }
        if rows != 0 || cols != 0 {
            self.move_after_commit(rows, cols);
            out.push(SheetEffect::Sync);
        }
    }

    fn send(&mut self, edit: GridEdit, out: &mut Vec<SheetEffect>) {
        if let Some(room) = &mut self.queue.edit_room {
            *room = room.saturating_sub(1);
        }
        self.queue.edits_pending = true;
        self.queue.edits_sent = self.queue.edits_sent.wrapping_add(1);
        self.queue.layout_pending |= matches!(
            edit,
            GridEdit::MoveRange { .. }
                | GridEdit::CreateTable { .. }
                | GridEdit::FillRange { .. }
                | GridEdit::Undo
                | GridEdit::Redo { .. }
        );
        // Views asked for before this edit no longer describe the sheet.
        self.bump_nav_seq();
        out.push(SheetEffect::Apply(edit));
    }

    fn go_to(
        &mut self,
        sheet: Option<SheetId>,
        row: u32,
        col: u32,
        extend: bool,
        out: &mut Vec<SheetEffect>,
    ) {
        if let Some(sheet) = sheet {
            self.select_sheet(sheet);
            if self.active_sheet != sheet {
                return;
            }
        }
        self.select_cell(row, col, extend);
        out.push(SheetEffect::Sync);
    }

    fn run_input(&mut self, input: SheetInput, date: CivilDate, out: &mut Vec<SheetEffect>) {
        match input {
            SheetInput::Key(k) | SheetInput::Command(k) => {
                match self.handle_key(&k.key, k.ctrl, k.shift, k.alt, false, date) {
                    GridKeyOutcome::Ignored | GridKeyOutcome::BeginInlineEdit { .. } => {}
                    GridKeyOutcome::ViewportChanged => out.push(SheetEffect::Sync),
                    GridKeyOutcome::FindEdge {
                        from_row,
                        from_col,
                        direction,
                        extend,
                        ..
                    } => self.ask(
                        NavKind::Edge { extend },
                        (from_row, from_col),
                        direction,
                        out,
                    ),
                    GridKeyOutcome::ExtendSelection {
                        anchor_row,
                        anchor_col,
                        from_row,
                        from_col,
                        direction,
                    } => self.ask(
                        NavKind::Extend {
                            anchor_row,
                            anchor_col,
                        },
                        (from_row, from_col),
                        direction,
                        out,
                    ),
                    GridKeyOutcome::ApplyEdit(edit) => self.send(edit, out),
                }
            }
            SheetInput::Select {
                sheet,
                row,
                col,
                extend,
            } => self.go_to(sheet, row, col, extend, out),
            SheetInput::Sheet(id) => {
                if self.select_sheet(id) {
                    out.push(SheetEffect::Sync);
                }
            }
            SheetInput::Paste(text) => self.paste(text, date, out),
            SheetInput::Copy(id) => out.push(SheetEffect::Copy(id)),
            SheetInput::Save(_) | SheetInput::ExportCsv(_) => {
                let stale = self.holds_stale(&input);
                if self.left_out(&input).is_empty() && stale.is_none() {
                    self.end_superseded(&input);
                    save_now(&input, out);
                } else {
                    // Nothing the user typed is left out, and no result that may be out of
                    // date is written, before they agree to it.
                    self.ask_about(input, stale);
                }
            }
            SheetInput::Agreed {
                save,
                stale,
                saved_at,
            } => {
                if saved_at == Some(self.queue.edits_sent) {
                    // Nothing was edited since the same file was saved.
                    return;
                }
                // An edit since the question can have left old results, or more of them. They
                // agreed to those of the workbook they were asked about.
                let now = self.holds_stale(&save);
                if now.is_some() && now != stale {
                    self.ask_about(*save, now);
                } else {
                    // The same save can have asked again while this answer waited.
                    self.end_question_about(&save);
                    save_now(&save, out);
                }
            }
            // A click is queued as its own step.
            SheetInput::Click { .. } => {}
        }
    }

    /// This file is saved now. So an open question about it is over, and one about another
    /// file stays.
    fn end_question_about(&mut self, save: &SheetInput) {
        let asked = &mut self.queue.asked_save;
        if asked.as_ref().is_some_and(|(other, _)| other == save) {
            *asked = None;
        }
    }

    /// This file is saved without a question: nothing of what an earlier one asked about is
    /// there any more. So an answer to that, which still waits, would only save the same once
    /// more. After another edit it would not be the same, and a save that the user asked for
    /// is none of this. Whether a step before the answer does edit is known once it has run.
    fn end_superseded(&mut self, save: &SheetInput) {
        self.end_question_about(save);
        let sent = self.queue.edits_sent;
        let mut may_edit = false;
        self.queue.steps.retain_mut(|step| {
            may_edit |= step.is_edit();
            match step {
                Step::Input(SheetInput::Agreed {
                    save: other,
                    saved_at,
                    ..
                }) if **other == *save => {
                    *saved_at = Some(sent);
                    may_edit
                }
                _ => true,
            }
        });
    }

    /// Whether an answer about this file waits that will still save it, or ask again.
    fn has_answer(&self, save: &SheetInput) -> bool {
        let sent = Some(self.queue.edits_sent);
        self.queue.steps.iter().any(|step| {
            matches!(step, Step::Input(SheetInput::Agreed { save: other, saved_at, .. })
                if **other == *save && *saved_at != sent)
        })
    }

    /// The user answers the open question about this file. That takes the place of every
    /// earlier answer about it that still waits.
    fn drop_answers(&mut self, save: &SheetInput) {
        self.queue.steps.retain(|step| {
            !matches!(step, Step::Input(SheetInput::Agreed { save: other, .. }) if **other == *save)
        });
    }

    /// Ask the user about a save. There is one question at a time, and none while their answer
    /// about this file waits: it looks again at what it is about when its turn comes, and a
    /// refused edit takes it out of the line. A stalled sheet has to say something now.
    fn ask_about(&mut self, save: SheetInput, stale: Option<[u8; 32]>) {
        if !self.queue.stalled && self.has_answer(&save) {
            return;
        }
        if self
            .queue
            .asked_save
            .as_ref()
            .is_some_and(|(asked, _)| *asked != save)
        {
            // Without such an entry nothing failed: the new question just takes its place.
            if let Some(entry) = self.asks_to_leave_out().first().copied() {
                self.end_question(Some(entry));
            }
        }
        self.queue.asked_save = Some((save, stale));
        self.queue.questions = self.queue.questions.wrapping_add(1);
    }

    /// Whether some results in the workbook may be out of date, for the notice above the sheet.
    /// Without a current view the summary says it: every edit brings a new one.
    pub fn has_stale_results(&self) -> bool {
        let patch = self.patch.as_ref().map(|p| p.recalc.stale);
        let summary = self.summary.as_ref().map(|s| s.recalc.stale);
        if self.is_current() {
            patch.or(summary)
        } else {
            summary.or(patch)
        }
        .unwrap_or(false)
    }

    /// The fingerprint of the workbook, if the file this input makes has results that may be
    /// out of date. The bytes of an untouched file are given back as they came, so they need no
    /// question.
    fn holds_stale(&self, save: &SheetInput) -> Option<[u8; 32]> {
        let summary = self.summary.as_ref();
        if let SheetInput::Save(format) = save {
            if summary.is_some_and(|s| !s.dirty && s.source_format == *format) {
                return None;
            }
        }
        let patch = self.patch.as_ref();
        if let Some(now) = patch.filter(|_| self.is_current()) {
            let stale = match save {
                // A CSV file has only its own sheet.
                SheetInput::ExportCsv(sheet) if now.sheet == *sheet => now.stale_here,
                _ => now.recalc.stale,
            };
            return stale.then_some(now.fingerprint);
        }
        // The view failed. The last one and the summary are all there is to go by, and neither
        // says which sheets have old results now.
        let stale =
            patch.is_some_and(|p| p.recalc.stale) || summary.is_some_and(|s| s.recalc.stale);
        let last = summary.map(|s| s.fingerprint);
        last.or_else(|| patch.map(|p| p.fingerprint))
            .filter(|_| stale)
    }

    pub fn moving(&self) -> bool {
        self.queue.moving
    }

    pub(super) fn forget_confirmation(&mut self) {
        if self.queue.moving || self.queue.creating_table {
            self.queue.moving = false;
            self.queue.creating_table = false;
            self.drop_dependent(None);
        }
    }

    pub fn cancel_copy(&mut self, id: u32) {
        self.queue
            .steps
            .retain(|s| !matches!(s, Step::Input(SheetInput::Copy(n)) if *n == id));
    }

    /// A range command may only observe a current selection with no newer input in line.
    pub fn clipboard_source(&self) -> Option<SheetRange> {
        if !self.is_current() || self.is_waiting() || self.recovery_conflict || self.is_truncated()
        {
            return None;
        }
        let source = SheetRange {
            sheet: self.active_sheet,
            range: self.patch.as_ref()?.selection,
        };
        source.is_valid().then_some(source)
    }

    pub fn table_selection(&self, formula: &FormulaBarState) -> Option<TableSelection> {
        if !self.is_editable() || !self.may_send() || formula.editing || formula.composing {
            return None;
        }
        Some(TableSelection {
            source: self.clipboard_source()?,
            epoch: self.nav_epoch,
            seq: self.nav_seq,
            before: self.patch.as_ref()?.fingerprint,
        })
    }

    /// Send only the rectangle shown in the dialog, never a later selection.
    pub fn create_table(
        &mut self,
        formula: &mut FormulaBarState,
        selected: TableSelection,
        header_row: bool,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let r = selected.source.range;
        if self.table_selection(formula) != Some(selected)
            || (header_row && r.start_row == r.end_row)
        {
            return vec![SheetEffect::TableRefused];
        }
        let mut out = Vec::new();
        self.queue.creating_table = true;
        formula.loaded = false;
        self.send(
            GridEdit::CreateTable {
                source: selected.source,
                header_row,
                before: selected.before,
                date,
            },
            &mut out,
        );
        out.push(SheetEffect::Sync);
        out
    }

    /// A confirmed cut never waits in the input queue or becomes a delayed clear.
    pub fn move_cut(
        &mut self,
        source: SheetRange,
        before: [u8; 32],
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let at = self.active_cell();
        let Some(dest) = source.destination(at) else {
            return Vec::new();
        };
        if self.clipboard_source().is_none()
            || !self.is_editable()
            || !self.may_send()
            || self.patch.as_ref().is_none_or(|p| p.fingerprint != before)
            || source == dest
            || dest.range.end_row >= self.max_rows()
            || dest.range.end_col >= self.max_cols()
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.queue.moving = true;
        self.send(
            GridEdit::MoveRange {
                source,
                at,
                before,
                date,
            },
            &mut out,
        );
        self.select_cell(at.row.0, at.col.0, false);
        self.select_cell(dest.range.end_row, dest.range.end_col, true);
        out.push(SheetEffect::Sync);
        out
    }

    /// Resolve the destination only after preceding jumps and edits. One paste
    /// consumes one worker slot, even when the selection spans many cells.
    fn paste(&mut self, text: String, date: CivilDate, out: &mut Vec<SheetEffect>) {
        let at = self.active_cell();
        let range = paste_range(at, &text)
            .ok()
            .filter(|range| range.end_row < self.max_rows() && range.end_col < self.max_cols());
        let Some(range) = range else {
            let dropped = self.drop_dependent(None);
            out.push(SheetEffect::PasteRefused);
            if dropped.steps() > 0 {
                out.push(SheetEffect::Dropped(dropped));
            }
            return;
        };
        self.send(GridEdit::Paste { at, text, date }, out);
        self.select_cell(range.start_row, range.start_col, false);
        self.select_cell(range.end_row, range.end_col, true);
        out.push(SheetEffect::Sync);
    }

    fn ask(
        &mut self,
        kind: NavKind,
        from: (u32, u32),
        direction: GridNavDirection,
        out: &mut Vec<SheetEffect>,
    ) {
        let request = NavRequest {
            kind,
            sheet: self.active_sheet,
            from_row: from.0,
            from_col: from.1,
            direction,
            nav_epoch: self.nav_epoch,
            nav_seq: self.nav_seq,
        };
        self.queue.jump = Some(Jump {
            request,
            asked: true,
        });
        out.push(SheetEffect::Ask(request));
    }

    pub(super) fn jump_answered(&mut self) {
        self.queue.jump = None;
    }

    pub(super) fn view_arrived(&mut self) {
        self.queue.view_failed = None;
        if !self.queue.edits_pending {
            self.queue.layout_pending = false;
        }
    }

    /// The worker said which cell a click hit, or could not say.
    pub fn on_click_answer(&mut self, id: u32, cell: Option<(u32, u32)>) {
        for step in &mut self.queue.steps {
            if let Step::Click {
                ask, cell: answer, ..
            } = step
            {
                if ask.id == id {
                    *answer = Some(cell);
                }
            }
        }
    }

    /// The worker refused the jump (`jump`), or the view that was asked for. The active
    /// cell stays where it is and the queue goes on. Returns whether to ask for the view.
    pub fn on_nav_failed(&mut self, jump: bool, nav_epoch: u32, nav_seq: u64) -> bool {
        if nav_epoch != self.nav_epoch || nav_seq != self.nav_seq {
            return false;
        }
        if jump {
            self.queue.jump.take().is_some()
        } else {
            self.queue.view_last_answered_scroll_rev = None;
            self.queue.view_failed = Some(nav_seq);
            false
        }
    }

    /// Show what the worker says the active cell holds. An edit it has not made yet can
    /// still change that.
    pub fn show_contents(&self, formula: &mut FormulaBarState, raw: &str) {
        formula.hydrate(self.active_cell(), raw);
        formula.loaded = self.is_current();
    }

    /// Whether edits are still on their way, and whether new ones would be refused.
    /// Returns true when the sheet has to be read again, now that the edits are in it.
    pub fn set_edit_state(
        &mut self,
        formula: &mut FormulaBarState,
        pending: bool,
        stalled: bool,
    ) -> bool {
        self.queue.stalled = stalled;
        if pending {
            if !self.queue.edits_pending {
                // Edits sent again after a choice of the user. Any of them can change
                // what a cell holds, or which cells are merged.
                self.queue.edits_pending = true;
                self.queue.layout_pending = true;
                formula.loaded = false;
                self.bump_nav_seq();
            }
            return false;
        }
        if !self.queue.edits_pending {
            return false;
        }
        self.queue.edits_pending = false;
        self.queue.moving = false;
        self.queue.creating_table = false;
        self.bump_nav_seq();
        true
    }

    /// The worker or supervisor refused an edit. The edits after it were not sent. The first,
    /// if it was an entry, is kept for the user to correct; the others are sent again, in order.
    /// Any queued save or export behind the refused edit is cancelled so it neither hangs nor
    /// exports without the refused change, and so is what depends on the refused edit. Returns
    /// what was dropped.
    pub fn on_refused(&mut self, edits: Vec<GridEdit>) -> Dropped {
        let mut edits = edits.into_iter();
        let mut entry = None;
        if let Some(GridEdit::SetInput { at, raw, .. }) = edits.next() {
            self.queue
                .refused
                .push_back(((at, raw), RefusedWhy::NotAccepted));
            entry = Some(at);
        }
        let rest: Vec<GridEdit> = edits.collect();
        for edit in rest.into_iter().rev() {
            self.queue.steps.push_front(Step::Resend(edit));
        }
        self.drop_dependent(entry)
    }

    /// An edit was not made. Drop what waits after it and depends on it: every save and
    /// export, and Undo, Redo and Fill. Without the edit, Undo would take back an older one,
    /// maybe out of sight, and Fill would copy what the cell held before.
    fn drop_dependent(&mut self, entry: Option<CellRef>) -> Dropped {
        // The notice about this takes the room of the one that ended.
        self.notice_room = None;
        let mut dropped = Dropped {
            entry,
            ..Dropped::default()
        };
        let mut not_saved: Option<LocalFormat> = None;
        self.queue.steps.retain(|step| {
            let kind = match step {
                Step::Input(SheetInput::Key(k) | SheetInput::Command(k)) => k.history_or_fill(),
                Step::Input(SheetInput::Copy(_)) => return false,
                Step::Input(input) => {
                    if let Some(format) = input.saves() {
                        // A CSV copy on the side does not make up for the file itself.
                        if not_saved.is_none_or(|kept| kept == LocalFormat::Csv) {
                            not_saved = Some(format);
                        }
                        return false;
                    }
                    None
                }
                Step::Resend(GridEdit::Undo) => Some(DroppedStep::Undo),
                Step::Resend(GridEdit::Redo { .. }) => Some(DroppedStep::Redo),
                Step::Resend(GridEdit::FillRange { .. }) => Some(DroppedStep::Fill),
                _ => None,
            };
            if let Some(kind) = kind {
                dropped.count(kind);
            }
            kind.is_none()
        });
        if let Some(format) = not_saved {
            dropped.save = true;
            self.tell_not_saved(entry, format);
        }
        dropped
    }

    /// Show that a save was not made. A workbook that was missed before, and that the user
    /// has not seen yet, is not made up for by a CSV copy.
    fn tell_not_saved(&mut self, entry: Option<CellRef>, format: LocalFormat) {
        self.notice_room = None;
        let format = self
            .queue
            .not_saved
            .map(|missed| missed.format)
            .filter(|format| *format != LocalFormat::Csv)
            .unwrap_or(format);
        self.queue.not_saved = Some(NotSaved {
            entry,
            discarded: false,
            format,
        });
    }

    /// The question ends without an answer: the save it was about was not made.
    fn end_question(&mut self, entry: Option<CellRef>) {
        let Some((save, _)) = self.queue.asked_save.take() else {
            return;
        };
        self.drop_answers(&save);
        if let Some(format) = save.saves() {
            self.tell_not_saved(entry, format);
        }
    }

    /// The save that was dropped and that the user has not seen or made up for yet.
    pub fn not_saved(&self) -> Option<NotSaved> {
        self.queue.not_saved
    }

    /// The user closed the notice about it.
    pub fn dismiss_not_saved(&mut self) {
        self.queue.not_saved = None;
    }

    /// A file was made. A CSV copy does not make up for a workbook that was not saved.
    pub fn on_saved(&mut self, format: LocalFormat) {
        self.notice_room = None;
        if self
            .queue
            .not_saved
            .is_some_and(|missed| format != LocalFormat::Csv || missed.format == format)
        {
            self.queue.not_saved = None;
        }
    }

    /// The bytes of the untouched file were given back. That does not go through the queue, and
    /// is the same save for it.
    pub fn on_original_saved(&mut self, format: LocalFormat) {
        self.end_superseded(&SheetInput::Save(format));
        self.on_saved(format);
    }

    /// The cells whose entries were not made and are not in the file this input saves, each
    /// once. A CSV file has only its own sheet.
    fn left_out(&self, save: &SheetInput) -> Vec<CellRef> {
        let mut seen = BTreeSet::new();
        self.queue
            .refused
            .iter()
            .map(|((at, _), _)| *at)
            .filter(|at| !matches!(save, SheetInput::ExportCsv(sheet) if *sheet != at.sheet))
            .filter(|at| seen.insert(*at))
            .collect()
    }

    /// The cells to name in the question whether to save without what was typed in them.
    /// Empty if there is no question.
    pub fn asks_to_leave_out(&self) -> Vec<CellRef> {
        self.queue
            .asked_save
            .as_ref()
            .map_or_else(Vec::new, |(save, _)| self.left_out(save))
    }

    /// The format of the file the question is about, if results that may be out of date
    /// would be in it. Nothing if there is no such question.
    pub fn asks_about_stale(&self) -> Option<LocalFormat> {
        let (save, stale) = self.queue.asked_save.as_ref()?;
        stale.and_then(|_| save.saves())
    }

    /// Changes with every save or export the user asks for.
    pub fn saves_asked(&self) -> u32 {
        self.queue.saves
    }

    /// Changes each time a save leads to the question, also when it is open already.
    pub fn questions_asked(&self) -> u32 {
        self.queue.questions
    }

    /// The user agreed to save all the same. An entry that is refused after this stops the
    /// save again, and so do old results they were not asked about.
    pub fn agree_to_leave_out(
        &mut self,
        formula: &mut FormulaBarState,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let Some((save, stale)) = self.queue.asked_save.take() else {
            return Vec::new();
        };
        self.drop_answers(&save);
        let agreed = SheetInput::Agreed {
            save: Box::new(save.clone()),
            stale,
            saved_at: None,
        };
        let out = self.input(formula, agreed, date);
        // The question stays if the save was not taken.
        if out.contains(&SheetEffect::FinishFirst) || out.contains(&SheetEffect::Busy) {
            self.queue.asked_save.get_or_insert((save, stale));
        }
        out
    }

    pub fn do_not_save(&mut self) {
        if let Some((save, _)) = self.queue.asked_save.take() {
            self.drop_answers(&save);
        }
    }

    /// Whether the focus is somewhere other than the sheet. To be said before a late answer
    /// lets waiting steps run.
    pub fn set_focus_elsewhere(&mut self, elsewhere: bool) {
        self.queue.focus_elsewhere = elsewhere;
    }

    /// Take every save or export that waits out of the queue, also one the user agreed to,
    /// and one they are still being asked about. Returns whether there was one: then the
    /// user has to be told.
    pub fn cancel_saves(&mut self) -> bool {
        let asked = self.queue.asked_save.take().is_some();
        let before = self.queue.steps.len();
        self.queue
            .steps
            .retain(|step| !matches!(step, Step::Input(input) if input.saves().is_some()));
        asked || self.queue.steps.len() != before
    }

    /// The oldest refused entry: its cell and its text.
    pub fn refused_entry(&self) -> Option<&(CellRef, String)> {
        self.queue.refused.front().map(|(entry, _)| entry)
    }

    /// Why the oldest refused entry was not made.
    pub fn refused_why(&self) -> Option<RefusedWhy> {
        self.queue.refused.front().map(|(_, why)| *why)
    }

    pub fn refused_count(&self) -> usize {
        self.queue.refused.len()
    }

    pub fn dismiss_refused(&mut self) {
        let entry = self.refused_entry().map(|(at, _)| *at);
        self.queue.refused.pop_front();
        if self.asks_to_leave_out().is_empty() && self.asks_about_stale().is_none() {
            self.end_question(entry);
        }
        if let Some(missed) = &mut self.queue.not_saved {
            let waits = |at| {
                self.queue
                    .refused
                    .iter()
                    .any(|((other, _), _)| *other == at)
            };
            if entry.is_some_and(|at| missed.entry == Some(at) && !waits(at)) {
                missed.discarded = true;
            }
        }
    }

    /// Go back to the oldest refused entry, with its text in the cell editor.
    pub fn edit_refused(
        &mut self,
        formula: &mut FormulaBarState,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let Some((at, raw)) = self.refused_entry().cloned() else {
            return Vec::new();
        };
        let go = SheetInput::Select {
            sheet: Some(at.sheet),
            row: at.row.0,
            col: at.col.0,
            extend: false,
        };
        let mut out = self.input(formula, go, date);
        if out.contains(&SheetEffect::FinishFirst) || out.contains(&SheetEffect::Busy) {
            return out;
        }
        self.queue.refused.pop_front();
        self.end_question(Some(at));
        // The editor comes after the move, so it opens on the refused cell.
        formula.begin_edit(Some(&raw), true);
        out.push(SheetEffect::FocusEditor);
        out
    }

    /// The view to ask the worker for, unless one is still on its way.
    pub fn request_view(&mut self) -> Option<GridViewport> {
        if self.queue.edits_pending && !self.queue.stalled {
            // The view is asked for once the edits are in it. An answer from before would
            // not be used.
            return None;
        }
        let view = self.to_viewport();
        if let Some(asked) = self.queue.view_asked {
            // Every edit and move has a new number, so the answer to the same view is current.
            self.queue.view_again |= asked != view;
            return None;
        }
        self.queue.view_asked_scroll_rev = Some(self.scroll_rev);
        self.queue.view_last_answered_scroll_rev = None;
        self.queue.view_asked = Some(view);
        Some(view)
    }

    /// The view request did not go out.
    pub fn view_not_sent(&mut self) {
        self.queue.view_asked = None;
        self.queue.view_asked_scroll_rev = None;
    }

    /// The worker answered the view request, or refused it. Returns whether to ask for a
    /// newer one.
    pub fn view_answered(&mut self) -> bool {
        self.queue.view_asked = None;
        self.queue.view_last_answered_scroll_rev = self.queue.view_asked_scroll_rev.take();
        std::mem::take(&mut self.queue.view_again)
    }

    /// The requests could not be sent, or went to a worker that is gone.
    pub fn forget_requests(&mut self) {
        self.queue.view_failed = None;
        self.queue.view_asked = None;
        self.queue.view_asked_scroll_rev = None;
        self.queue.view_last_answered_scroll_rev = None;
        self.queue.view_again = false;
        if let Some(jump) = &mut self.queue.jump {
            jump.asked = false;
        }
        for step in &mut self.queue.steps {
            if let Step::Click { asked, cell, .. } = step {
                *asked = cell.is_some();
            }
        }
    }

    /// Ask again for everything the worker has not answered and no longer knows about.
    pub fn repeat_requests(&mut self) -> Vec<SheetEffect> {
        let mut out = Vec::new();
        if let Some(jump) = self.queue.jump.as_mut().filter(|jump| !jump.asked) {
            jump.asked = true;
            jump.request.nav_epoch = self.nav_epoch;
            jump.request.nav_seq = self.nav_seq;
            out.push(SheetEffect::Ask(jump.request));
        }
        // A click is asked again when it is first in line: see `run`.
        out
    }
}
