//! Shared formula-bar and inline-cell editor state machine.
//!
//! Links the formula bar and inline cell editor to one draft, isolates formula syntax
//! LTR while respecting text direction for plain text, commits once on Enter/Tab after
//! IME composition ends, discards cleanly on Escape, and treats untrusted paste as
//! literal unless formula entry is explicit.

use crate::overlay::is_rtl_text;
use maktab_protocol::web::sheet::{CellRef, CivilDate, GridEdit};

/// Action returned when handling Enter, Tab or Escape inside the formula bar or inline editor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormulaCommitAction {
    /// Stay in editing mode (e.g. IME composition still active).
    None,
    /// Commit a single `SetInput` edit and optionally advance focus (`move_row`, `move_col`).
    Commit {
        edit: GridEdit,
        move_row: i32,
        move_col: i32,
    },
    /// Draft was unchanged; exit editing and advance focus without mutating the workbook.
    NoChange { move_row: i32, move_col: i32 },
    /// Discard the draft and restore the committed raw value.
    Cancel,
}

/// Single editing draft shared between the formula bar and inline cell editor.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FormulaBarState {
    pub active: CellRef,
    pub committed_raw: String,
    pub draft: String,
    pub editing: bool,
    pub inline_open: bool,
    pub composing: bool,
    /// Pending draft preserved when a worker crash or external change causes a conflict.
    pub conflict_candidate: Option<String>,
}

impl FormulaBarState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// True when the active draft starts with `=` and must be isolated LTR.
    pub fn is_formula(&self) -> bool {
        self.draft.starts_with('=')
    }

    /// Direction attribute for the formula bar / inline editor:
    /// formula syntax is strictly LTR; plain text follows its strong direction or sheet RTL.
    pub fn input_dir(&self, sheet_rtl: bool) -> &'static str {
        if self.is_formula() {
            "ltr"
        } else if !self.draft.is_empty() {
            if is_rtl_text(&self.draft) {
                "rtl"
            } else {
                "ltr"
            }
        } else if sheet_rtl {
            "rtl"
        } else {
            "ltr"
        }
    }

    /// Immediately switch the targeted active cell when the grid selection moves locally
    /// (before the asynchronous `GridPatch` returns from the worker), so immediate typing
    /// or commit never targets the previous cell.
    pub fn set_active_cell(&mut self, at: CellRef) {
        if self.active == at {
            return;
        }
        self.active = at;
        self.committed_raw.clear();
        self.draft.clear();
        self.editing = false;
        self.inline_open = false;
        self.composing = false;
        self.conflict_candidate = None;
    }

    /// Synchronize with the worker's committed raw input for `at`.
    /// Never overwrites an active IME composition or an in-progress local edit on `at`;
    /// preserves dirty drafts as conflict candidates if the underlying cell changed concurrently.
    pub fn hydrate(&mut self, at: CellRef, raw: &str) {
        if self.composing {
            return;
        }
        if self.active == at && self.editing && self.draft != self.committed_raw {
            if self.committed_raw != raw {
                self.conflict_candidate = Some(self.draft.clone());
                self.committed_raw = raw.to_owned();
            }
            return;
        }
        self.active = at;
        self.committed_raw = raw.to_owned();
        self.draft = raw.to_owned();
        self.editing = false;
        self.inline_open = false;
    }

    /// Begin editing the active cell (either in the formula bar or inline on the grid).
    pub fn begin_edit(&mut self, initial: Option<&str>, inline: bool) {
        self.editing = true;
        self.inline_open = inline;
        if let Some(seed) = initial {
            self.draft = seed.to_owned();
        }
    }

    pub fn on_input(&mut self, value: String) {
        self.editing = true;
        self.draft = value;
    }

    pub fn on_composition_start(&mut self) {
        self.composing = true;
        self.editing = true;
    }

    /// End IME composition with the browser's final reconciled string.
    /// Does not emit a commit on its own; commit happens once on Enter/Tab/Confirm.
    pub fn on_composition_end(&mut self, final_value: String) {
        self.composing = false;
        self.draft = final_value;
    }

    /// Commit the active draft once, ignoring commits while an IME composition is open.
    pub fn commit(&mut self, date: CivilDate, move_row: i32, move_col: i32) -> FormulaCommitAction {
        if self.composing {
            return FormulaCommitAction::None;
        }
        let changed = self.draft != self.committed_raw;
        let raw = self.draft.clone();
        self.editing = false;
        self.inline_open = false;
        self.conflict_candidate = None;
        if !changed {
            return FormulaCommitAction::NoChange { move_row, move_col };
        }
        self.committed_raw = raw.clone();
        FormulaCommitAction::Commit {
            edit: GridEdit::SetInput {
                at: self.active,
                raw,
                date,
            },
            move_row,
            move_col,
        }
    }

    /// Discard edits on Escape and restore the committed raw cell text.
    pub fn cancel(&mut self) -> FormulaCommitAction {
        self.composing = false;
        self.editing = false;
        self.inline_open = false;
        self.draft = self.committed_raw.clone();
        FormulaCommitAction::Cancel
    }

    /// Handle Enter, Tab or Escape inside the formula bar or inline cell editor.
    pub fn handle_key(
        &mut self,
        key: &str,
        shift: bool,
        composing: bool,
        sheet_rtl: bool,
        date: CivilDate,
    ) -> FormulaCommitAction {
        if composing || self.composing {
            return FormulaCommitAction::None;
        }
        match key {
            "Enter" => self.commit(date, if shift { -1 } else { 1 }, 0),
            "Tab" => {
                let step = if shift { -1 } else { 1 };
                let _ = sheet_rtl; // Tab always moves logically forward/back.
                self.commit(date, 0, step)
            }
            "Escape" => self.cancel(),
            _ => FormulaCommitAction::None,
        }
    }

    /// Reapply a preserved conflict candidate into the active draft.
    pub fn restore_conflict_candidate(&mut self) -> bool {
        let Some(candidate) = self.conflict_candidate.take() else {
            return false;
        };
        self.draft = candidate;
        self.editing = true;
        true
    }

    pub fn discard_conflict_candidate(&mut self) {
        self.conflict_candidate = None;
    }

    /// Sanitize untrusted clipboard paste: strip NUL/control bytes, collapse line breaks
    /// into spaces, and neutralize leading `=` as literal text unless formula entry is
    /// already explicit (`self.draft.starts_with('=')`).
    pub fn sanitize_paste(&self, pasted: &str) -> String {
        let cleaned = clean_pasted_text(pasted);
        let explicit_formula = self.draft.starts_with('=');
        if !explicit_formula && cleaned.starts_with('=') {
            format!("'{cleaned}")
        } else {
            cleaned
        }
    }

    /// Apply a clipboard paste event into the active draft at optional UTF-16 selection
    /// bounds `(sel_start, sel_end)` from an `HTMLInputElement`. Neutralizes pasted
    /// formulas (such as `=HYPERLINK(...)`) as literal text with a leading `'` unless the
    /// user had already explicitly entered formula mode (`=`) before the paste site.
    pub fn apply_paste(
        &mut self,
        pasted: &str,
        sel_start_utf16: Option<usize>,
        sel_end_utf16: Option<usize>,
    ) -> String {
        let cleaned = clean_pasted_text(pasted);
        let start_byte = sel_start_utf16
            .map(|u| utf16_to_byte_index(&self.draft, u))
            .unwrap_or(self.draft.len());
        let end_byte = sel_end_utf16
            .map(|u| utf16_to_byte_index(&self.draft, u))
            .unwrap_or(self.draft.len())
            .max(start_byte);
        let prefix = &self.draft[..start_byte];
        let suffix = &self.draft[end_byte..];
        let explicit_formula = prefix.starts_with('=');
        let inserted = if !explicit_formula && prefix.is_empty() && cleaned.starts_with('=') {
            format!("'{cleaned}")
        } else {
            cleaned
        };
        let mut next = String::with_capacity(prefix.len() + inserted.len() + suffix.len());
        next.push_str(prefix);
        next.push_str(&inserted);
        next.push_str(suffix);
        self.draft = next.clone();
        self.editing = true;
        next
    }
}

fn clean_pasted_text(pasted: &str) -> String {
    pasted
        .chars()
        .filter(|&c| c == '\t' || c == '\n' || c == '\r' || !c.is_control())
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            other => other,
        })
        .collect()
}

fn utf16_to_byte_index(s: &str, utf16_offset: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    s.len()
}
