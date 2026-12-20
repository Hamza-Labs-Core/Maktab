//! Grid input that arrives while a jump is still waiting for the worker.
//!
//! `Ctrl+Arrow` and, on sheets with merged cells, `Shift+Arrow` need the whole sheet, so
//! the worker answers them. Anything pressed or clicked meanwhile is meant for the cell the
//! jump lands on. It is held here and replayed in order once the new cell is on screen, or
//! once the worker refuses the jump.

use super::formula_bar::{FormulaBarState, FormulaCommitAction};
use super::grid::{GridKeyOutcome, JadawelGridState};
use maktab_protocol::web::sheet::{CivilDate, GridEdit, GridNavDirection, SheetId};
use std::collections::VecDeque;

/// Held inputs beyond this are ignored, so a stuck key cannot grow the queue forever.
pub const MAX_HELD_INPUTS: usize = 512;

/// One key press on the grid.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SheetKey {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub composing: bool,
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

    fn is_printable(&self) -> bool {
        self.key.chars().count() == 1 && !self.key.chars().all(char::is_control)
    }

    /// Whether the grid or its cell editor would use this key. Browser shortcuts are not
    /// held, so they keep working.
    fn is_for_sheet(&self, editable: bool) -> bool {
        if self.composing || self.alt {
            return false;
        }
        if self.ctrl {
            return match self.key.as_str() {
                "z" | "Z" | "y" | "Y" | "d" | "D" | "r" | "R" => editable,
                "Home" | "End" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" | "+"
                | "=" | "-" | "0" => true,
                _ => false,
            };
        }
        matches!(
            self.key.as_str(),
            "Home"
                | "End"
                | "ArrowUp"
                | "ArrowDown"
                | "ArrowLeft"
                | "ArrowRight"
                | "Tab"
                | "Enter"
                | "Escape"
                | "PageUp"
                | "PageDown"
                | "F2"
                | "F9"
                | "Delete"
                | "Backspace"
        ) || self.is_printable()
    }
}

/// Something the user did that depends on, or changes, the active cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetInput {
    Key(SheetKey),
    /// A toolbar button, named by its keyboard shortcut.
    Command(SheetKey),
    Select {
        row: u32,
        col: u32,
        extend: bool,
    },
    /// Open the cell editor on a double-clicked cell.
    EditCell {
        row: u32,
        col: u32,
    },
    Sheet(SheetId),
}

/// What the shell must do after an input, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SheetEffect {
    /// Waiting for the worker. The browser must not act on the key either.
    Held,
    /// Show the new active cell and send the viewport.
    Sync,
    Ask(NavRequest),
    Apply(GridEdit),
    /// The cell editor is open and needs the keyboard focus.
    FocusEditor,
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
enum Waiting {
    /// For the cell the jump lands on.
    Answer(NavRequest),
    /// For the contents of that cell, which `F2` and typing start from.
    Contents,
}

/// The jump in progress and everything held behind it.
#[derive(Clone, Debug, Default)]
pub struct PendingNav {
    waiting: Option<Waiting>,
    held: VecDeque<SheetInput>,
}

impl PendingNav {
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    pub(super) fn answered(&mut self) {
        if matches!(self.waiting, Some(Waiting::Answer(_))) {
            self.waiting = Some(Waiting::Contents);
        }
    }

    pub(super) fn contents_arrived(&mut self) {
        if self.waiting == Some(Waiting::Contents) {
            self.waiting = None;
        }
    }
}

impl JadawelGridState {
    /// Handle one input, or hold it while a jump is waiting. An empty result means the
    /// input is not for the sheet.
    pub fn input(
        &mut self,
        formula: &mut FormulaBarState,
        input: SheetInput,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        if !self.nav.is_waiting() {
            return self.run_input(formula, input, date);
        }
        if let SheetInput::Key(key) = &input {
            if !key.is_for_sheet(self.is_editable()) {
                return Vec::new();
            }
        }
        if self.nav.held.len() < MAX_HELD_INPUTS {
            self.nav.held.push_back(input);
        }
        vec![SheetEffect::Held]
    }

    /// Replay held input, in order, until it runs out or another jump has to wait.
    pub fn resume(&mut self, formula: &mut FormulaBarState, date: CivilDate) -> Vec<SheetEffect> {
        let mut out = Vec::new();
        let mut replayed = false;
        while !self.nav.is_waiting() {
            let Some(input) = self.nav.held.pop_front() else {
                break;
            };
            replayed = true;
            let effects = if formula.inline_open {
                self.run_editor_input(formula, input, date)
            } else {
                self.run_input(formula, input, date)
            };
            // The next input may need the contents of the cell this one moved to.
            if effects.contains(&SheetEffect::Sync)
                && !self.nav.is_waiting()
                && !self.nav.held.is_empty()
            {
                self.nav.waiting = Some(Waiting::Contents);
            }
            out.extend(effects);
        }
        if replayed {
            out.retain(|effect| *effect != SheetEffect::FocusEditor);
            if formula.inline_open {
                out.push(SheetEffect::FocusEditor);
            }
        }
        out
    }

    /// The worker refused the jump (`jump`) or the cell contents that follow it. The active
    /// cell stays where it is. Returns whether held input can be replayed now.
    pub fn on_nav_failed(&mut self, jump: bool, nav_epoch: u32, nav_seq: u64) -> bool {
        if nav_epoch != self.nav_epoch || nav_seq != self.nav_seq {
            return false;
        }
        let failed = match self.nav.waiting {
            Some(Waiting::Answer(_)) => jump,
            Some(Waiting::Contents) => !jump,
            None => false,
        };
        if failed {
            self.nav.waiting = None;
        }
        failed
    }

    /// The jump to ask for again. A restarted worker has forgotten it.
    pub fn repeat_nav(&mut self) -> Option<NavRequest> {
        let Some(Waiting::Answer(request)) = &mut self.nav.waiting else {
            return None;
        };
        request.nav_epoch = self.nav_epoch;
        request.nav_seq = self.nav_seq;
        Some(*request)
    }

    /// Editing has started in the formula bar, for the cell it shows. Forget the jump, so a
    /// late answer cannot move the active cell under the draft.
    pub fn cancel_nav(&mut self) -> bool {
        let waited = self.nav.is_waiting();
        self.nav = PendingNav::default();
        if waited {
            self.bump_nav_seq();
        }
        waited
    }

    fn ask(
        &mut self,
        kind: NavKind,
        from: (u32, u32),
        direction: GridNavDirection,
    ) -> Vec<SheetEffect> {
        let request = NavRequest {
            kind,
            sheet: self.active_sheet,
            from_row: from.0,
            from_col: from.1,
            direction,
            nav_epoch: self.nav_epoch,
            nav_seq: self.nav_seq,
        };
        self.nav.waiting = Some(Waiting::Answer(request));
        vec![SheetEffect::Ask(request)]
    }

    fn run_input(
        &mut self,
        formula: &mut FormulaBarState,
        input: SheetInput,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        match input {
            SheetInput::Key(k) | SheetInput::Command(k) => {
                match self.handle_key(&k.key, k.ctrl, k.shift, k.alt, k.composing, date) {
                    GridKeyOutcome::Ignored => Vec::new(),
                    GridKeyOutcome::ViewportChanged => vec![SheetEffect::Sync],
                    GridKeyOutcome::FindEdge {
                        from_row,
                        from_col,
                        direction,
                        extend,
                        ..
                    } => self.ask(NavKind::Edge { extend }, (from_row, from_col), direction),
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
                    ),
                    GridKeyOutcome::BeginInlineEdit { initial } => {
                        formula.begin_edit(initial.as_deref(), true);
                        vec![SheetEffect::FocusEditor]
                    }
                    GridKeyOutcome::ApplyEdit(edit) => vec![SheetEffect::Apply(edit)],
                }
            }
            SheetInput::Select { row, col, extend } => {
                self.select_cell(row, col, extend);
                vec![SheetEffect::Sync]
            }
            SheetInput::EditCell { row, col } => {
                if !self.is_editable() {
                    return Vec::new();
                }
                if (self.active_row, self.active_col) != (row, col) {
                    self.select_cell(row, col, false);
                }
                formula.begin_edit(None, true);
                vec![SheetEffect::FocusEditor]
            }
            SheetInput::Sheet(id) => {
                if self.select_sheet(id) {
                    vec![SheetEffect::Sync]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Replay one input into the cell editor that an earlier held key opened.
    fn run_editor_input(
        &mut self,
        formula: &mut FormulaBarState,
        input: SheetInput,
        date: CivilDate,
    ) -> Vec<SheetEffect> {
        let action = match &input {
            SheetInput::Key(k) if !k.ctrl && !k.alt => match k.key.as_str() {
                "Enter" | "Tab" | "Escape" => {
                    formula.handle_key(&k.key, k.shift, false, self.is_rtl(), date)
                }
                "Backspace" => {
                    let mut draft = formula.draft.clone();
                    draft.pop();
                    formula.on_input(draft);
                    return Vec::new();
                }
                _ if k.is_printable() => {
                    let draft = format!("{}{}", formula.draft, k.key);
                    formula.on_input(draft);
                    return Vec::new();
                }
                _ => {
                    // Moving the caret cannot be replayed. Leave the draft open and drop
                    // the rest rather than commit text the user did not type.
                    self.nav.held.clear();
                    return Vec::new();
                }
            },
            SheetInput::Key(_) => {
                self.nav.held.clear();
                return Vec::new();
            }
            // A click or a toolbar button ends the edit first.
            _ => formula.commit(date, 0, 0),
        };
        let mut out = Vec::new();
        let (move_row, move_col) = match action {
            FormulaCommitAction::Commit {
                edit,
                move_row,
                move_col,
            } => {
                out.push(SheetEffect::Apply(edit));
                (move_row, move_col)
            }
            FormulaCommitAction::NoChange { move_row, move_col } => (move_row, move_col),
            FormulaCommitAction::Cancel | FormulaCommitAction::None => (0, 0),
        };
        if move_row != 0 || move_col != 0 {
            self.move_after_commit(move_row, move_col);
            out.push(SheetEffect::Sync);
        }
        if !matches!(input, SheetInput::Key(_)) {
            out.extend(self.run_input(formula, input, date));
        }
        out
    }
}
