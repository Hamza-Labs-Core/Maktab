//! Shared formula-bar and inline-cell editor state machine.
//!
//! Links the formula bar and inline cell editor to one draft, isolates formula syntax
//! LTR while respecting text direction for plain text, commits once on Enter/Tab after
//! IME composition ends, discards cleanly on Escape, and treats untrusted paste as
//! literal unless formula entry is explicit.

use crate::overlay::is_rtl_text;
use maktab_protocol::web::sheet::{CellRef, CivilDate, GridEdit};
use unicode_segmentation::UnicodeSegmentation;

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

/// What an open draft starts from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditBase {
    /// The draft is the whole text.
    #[default]
    Whole,
    /// The cell's contents are not known yet. The draft goes after them, without their
    /// last `trim` characters. `stuck` is set by a key that cannot be applied to text that
    /// is not there: the draft then stays open until the user has seen the result.
    /// `placed` says that it is stuck only because the caret was put somewhere in that text.
    /// In an empty cell there is only one place, so the draft can be entered after all.
    Pending {
        trim: usize,
        stuck: bool,
        placed: bool,
    },
}

/// A finished entry, for whichever cell is active when its turn comes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    text: String,
    /// Put the text after the cell's contents, without their last characters.
    after_contents: Option<usize>,
    /// If the cell turns out to hold something, the user has to see the result first.
    unseen: bool,
    untouched: bool,
    pub move_row: i32,
    pub move_col: i32,
}

impl Entry {
    /// Nothing was typed. Only the move is left to do.
    pub fn is_untouched(&self) -> bool {
        self.untouched
    }

    pub fn needs_contents(&self) -> bool {
        self.after_contents.is_some() && !self.untouched
    }

    /// The whole text, if the user has to see it before it is entered in a cell that
    /// holds `contents`.
    pub fn to_show_first(&self, contents: &str) -> Option<String> {
        (self.unseen && !self.untouched && !contents.is_empty()).then(|| self.after(contents))
    }

    fn after(&self, contents: &str) -> String {
        let kept = self
            .after_contents
            .map_or("", |trim| trimmed(contents, trim));
        format!("{kept}{}", self.text)
    }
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
    pub base: EditBase,
    /// `committed_raw` is what the active cell holds.
    pub loaded: bool,
    /// The editor was opened to type in, and nothing has been typed.
    pub untouched: bool,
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
        self.loaded = false;
        self.conflict_candidate = None;
        // An open editor comes after the move. Its draft belongs to the new cell.
        if !self.editing {
            self.close();
        }
    }

    /// Synchronize with the worker's committed raw input for `at`.
    /// Never overwrites an active IME composition or an in-progress local edit on `at`;
    /// preserves dirty drafts as conflict candidates if the underlying cell changed concurrently.
    pub fn hydrate(&mut self, at: CellRef, raw: &str) {
        let known = self.active == at && self.loaded;
        let changed = self.draft != self.committed_raw;
        self.active = at;
        if self.editing || self.composing {
            if self.base == EditBase::Whole && !self.composing {
                if known && !changed && !self.untouched {
                    self.draft = raw.to_owned();
                } else if known && !self.untouched && self.committed_raw != raw {
                    self.conflict_candidate = Some(self.draft.clone());
                }
            }
            self.committed_raw = raw.to_owned();
            self.loaded = true;
            return;
        }
        self.committed_raw = raw.to_owned();
        self.loaded = true;
        self.close();
    }

    /// Show the cell's own contents again.
    fn close(&mut self) {
        self.draft = self.committed_raw.clone();
        self.editing = false;
        self.inline_open = false;
        self.composing = false;
        self.base = EditBase::Whole;
        self.untouched = false;
    }

    /// Open an empty editor that replaces the cell's contents.
    pub fn begin_replace(&mut self) {
        self.draft.clear();
        self.editing = true;
        self.base = EditBase::Whole;
        self.untouched = true;
    }

    /// Open an editor on contents that are still on their way.
    pub fn begin_pending(&mut self, inline: bool, stuck: bool) {
        self.draft.clear();
        self.editing = true;
        self.inline_open = inline;
        self.base = EditBase::Pending {
            trim: 0,
            stuck,
            placed: stuck,
        };
        self.untouched = true;
    }

    /// The contents have arrived. Returns whether the draft changed.
    pub fn resolve_pending(&mut self) -> bool {
        let EditBase::Pending { trim, .. } = self.base else {
            return false;
        };
        if self.composing {
            return false;
        }
        self.draft = format!("{}{}", trimmed(&self.committed_raw, trim), self.draft);
        self.base = EditBase::Whole;
        self.untouched = false;
        true
    }

    /// The draft cannot be saved as it stands: an input method is open, or part of it
    /// could not be applied yet.
    pub fn is_unfinishable(&self) -> bool {
        self.composing
            || !self.untouched && matches!(self.base, EditBase::Pending { stuck: true, .. })
    }

    /// `Enter` and `Tab` can take the draft now. If the cell turns out to hold something,
    /// the draft is shown again and not entered.
    pub fn can_enter(&self) -> bool {
        !self.is_unfinishable()
            || !self.composing && matches!(self.base, EditBase::Pending { placed: true, .. })
    }

    /// Whether closing the editor now would lose something the user typed.
    pub fn is_changed(&self) -> bool {
        self.composing
            || self.editing
                && !self.untouched
                && match self.base {
                    EditBase::Pending { .. } => true,
                    EditBase::Whole => !self.loaded || self.draft != self.committed_raw,
                }
    }

    /// Close the editor and take its entry.
    pub fn finish(&mut self, move_row: i32, move_col: i32) -> Option<Entry> {
        if !self.editing || !self.can_enter() {
            return None;
        }
        let entry = Entry {
            // Preserve whether the user actually typed/modified the draft rather than
            // comparing against the pre-navigation cell's committed value; any no-op
            // equality skip runs in `take_entry` once the destination cell is resolved.
            untouched: self.untouched,
            unseen: matches!(self.base, EditBase::Pending { placed: true, .. }),
            after_contents: match self.base {
                EditBase::Pending { trim, .. } => Some(trim),
                EditBase::Whole => None,
            },
            text: std::mem::take(&mut self.draft),
            move_row,
            move_col,
        };
        self.conflict_candidate = None;
        self.close();
        Some(entry)
    }

    /// The new contents of the active cell after `entry`, or `None` if it stays the same.
    pub fn take_entry(&mut self, entry: Entry) -> Option<String> {
        if entry.untouched {
            return None;
        }
        let raw = entry.after(&self.committed_raw);
        if self.loaded && raw == self.committed_raw {
            return None;
        }
        self.committed_raw = raw.clone();
        self.loaded = true;
        if !self.editing {
            self.close();
        }
        Some(raw)
    }

    /// Begin editing the active cell (either in the formula bar or inline on the grid).
    pub fn begin_edit(&mut self, initial: Option<&str>, inline: bool) {
        self.editing = true;
        self.inline_open = inline;
        self.base = EditBase::Whole;
        self.untouched = false;
        if let Some(seed) = initial {
            self.draft = seed.to_owned();
        }
    }

    pub fn on_input(&mut self, value: String) {
        self.editing = true;
        // A cancelled input method leaves an empty field, and nothing was typed.
        self.untouched &= value.is_empty();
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
        self.untouched &= final_value.is_empty();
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
        self.close();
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
        sanitize_paste_for_prefix(&self.draft, pasted)
    }

    /// Apply a clipboard paste event into the active draft at optional UTF-16 selection
    /// bounds `(sel_start, sel_end)` from an `HTMLInputElement`. Routes through the same
    /// paste sanitizer as [`Self::sanitize_paste`], neutralizing pasted formulas (such as
    /// `=HYPERLINK(...)`) as literal text with a leading `'` unless the user had already
    /// explicitly entered formula mode (`=`) before the paste site.
    pub fn apply_paste(
        &mut self,
        pasted: &str,
        sel_start_utf16: Option<usize>,
        sel_end_utf16: Option<usize>,
    ) -> String {
        let start_byte = sel_start_utf16
            .map(|u| utf16_to_byte_index(&self.draft, u))
            .unwrap_or(self.draft.len());
        let end_byte = sel_end_utf16
            .map(|u| utf16_to_byte_index(&self.draft, u))
            .unwrap_or(self.draft.len())
            .max(start_byte);
        let prefix = &self.draft[..start_byte];
        let suffix = &self.draft[end_byte..];
        let inserted = sanitize_paste_for_prefix(prefix, pasted);
        let mut next = String::with_capacity(prefix.len() + inserted.len() + suffix.len());
        next.push_str(prefix);
        next.push_str(&inserted);
        next.push_str(suffix);
        self.draft = next.clone();
        self.editing = true;
        self.untouched = false;
        next
    }
}

fn sanitize_paste_for_prefix(prefix: &str, pasted: &str) -> String {
    let cleaned: String = pasted
        .chars()
        .filter(|&c| c == '\t' || c == '\n' || c == '\r' || !c.is_control())
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            other => other,
        })
        .collect();
    if prefix.is_empty() && cleaned.starts_with('=') {
        format!("'{cleaned}")
    } else {
        cleaned
    }
}

/// `text` without its last `count` characters, as Backspace removes them.
fn trimmed(text: &str, count: usize) -> &str {
    let mut end = text.len();
    for _ in 0..count {
        let Some(last) = text[..end].graphemes(true).next_back() else {
            break;
        };
        // A mark on a letter goes by itself, as in Arabic. An emoji goes as a whole.
        let by_itself = last.chars().next().is_some_and(char::is_alphabetic);
        end -= match last.chars().next_back() {
            Some(mark) if by_itself => mark.len_utf8(),
            _ => last.len(),
        };
    }
    &text[..end]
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
