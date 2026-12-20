//! Reconciles native input events into committed edits.
//!
//! The browser owns the text while an input method composes: nothing is sent to an
//! engine until the composition ends. Browsers disagree on the order of the last
//! `input` and `compositionend`, repeat the final value, and may end a composition by
//! taking focus away. This state machine turns any of those orders into exactly one
//! edit for a committed composition and none for a cancelled one. It holds no DOM
//! handle and performs no I/O.
//!
//! The text and revision are frozen when a composition starts. If either changed by
//! the time it ends, the composed draft is handed back as a conflict instead of being
//! applied to text the user was not looking at.
//!
//! Telemetry carries the outcome only. No value, draft, offset or key is recorded.

use crate::graphemes::diff_edit;
use maktab_protocol::web::frame::TextEdit;

/// What the shell does after one input event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Nothing to commit: a preedit update, a repeated final value or a cancellation.
    Ignore,
    /// Commit this single edit. `composition` names the composition that produced it.
    Commit {
        composition: Option<u32>,
        edit: TextEdit,
    },
    /// The text changed under the composition. Keep `draft` for the user to review.
    Conflict { composition: u32, draft: String },
}

#[derive(Clone, Debug)]
struct Active {
    id: u32,
    rev: u32,
    /// Committed text when the composition started.
    frozen: String,
}

/// One input surface's composition state.
#[derive(Clone, Debug, Default)]
pub struct Reconciler {
    next_id: u32,
    active: Option<Active>,
}

/// True when the first letter of `text` belongs to a right-to-left script.
pub fn is_rtl_text(text: &str) -> bool {
    text.chars()
        .find(|ch| ch.is_alphabetic())
        .is_some_and(|ch| matches!(ch as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn direction(rtl: bool) -> &'static str {
    if rtl {
        "rtl"
    } else {
        "ltr"
    }
}

fn report_commit(outcome: &'static str, rtl: bool) {
    tracing::info!(
        name: "ime.commit",
        op_kind = "replace",
        direction = direction(rtl),
        outcome = outcome,
        "composition settled"
    );
}

fn report_conflict(rtl: bool) {
    tracing::warn!(
        name: "ime.conflict",
        op_kind = "replace",
        direction = direction(rtl),
        outcome = "failed",
        code = "conflict",
        "composition conflict"
    );
}

impl Reconciler {
    pub fn new() -> Self {
        Self::default()
    }

    /// True between `compositionstart` and the event that ends the composition.
    /// Shortcuts, navigation and export wait while this holds.
    pub fn is_composing(&self) -> bool {
        self.active.is_some()
    }

    /// `compositionstart`: freeze the committed text and its revision. A second start
    /// without an end keeps the first freeze.
    pub fn start(&mut self, committed: &str, rev: u32) -> u32 {
        if let Some(active) = &self.active {
            return active.id;
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.active = Some(Active {
            id: self.next_id,
            rev,
            frozen: committed.to_owned(),
        });
        self.next_id
    }

    /// An `input` event with the surface's whole `value`.
    ///
    /// While a composition is open the browser owns the text, whatever the event's own
    /// composing flag says, so the final value is taken at the end instead. Outside a
    /// composition a value equal to the committed text is a repeat and is ignored.
    pub fn input(&mut self, value: &str, committed: &str) -> Outcome {
        if self.active.is_some() {
            return Outcome::Ignore;
        }
        match diff_edit(committed, value, 0) {
            Some(edit) => Outcome::Commit {
                composition: None,
                edit,
            },
            None => Outcome::Ignore,
        }
    }

    /// `compositionend` with the surface's whole `value`.
    pub fn end(&mut self, value: &str, committed: &str, rev: u32, rtl: bool) -> Outcome {
        let Some(active) = self.active.take() else {
            // An end with no start: treat the value as ordinary input.
            return self.input(value, committed);
        };
        let Some(edit) = diff_edit(&active.frozen, value, 0) else {
            report_commit("cancelled", rtl);
            return Outcome::Ignore;
        };
        if rev != active.rev || committed != active.frozen {
            report_conflict(rtl);
            return Outcome::Conflict {
                composition: active.id,
                draft: edit.text,
            };
        }
        report_commit("ok", rtl);
        Outcome::Commit {
            composition: Some(active.id),
            edit,
        }
    }

    /// Focus left the surface. An open composition ends with whatever is visible.
    pub fn blur(&mut self, value: &str, committed: &str, rev: u32, rtl: bool) -> Outcome {
        if self.active.is_none() {
            return Outcome::Ignore;
        }
        self.end(value, committed, rev, rtl)
    }

    /// Drop an open composition without committing, when its document went away.
    pub fn reset(&mut self) {
        self.active = None;
    }
}
