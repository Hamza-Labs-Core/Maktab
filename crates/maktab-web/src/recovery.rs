//! Tab-local recovery state: the immutable original and a bounded journal of
//! acknowledged operations.
//!
//! This protects against worker failures while the tab lives. Nothing here is written
//! to IndexedDB, the public font cache or any network. Reload and process loss need a
//! separately authorized regional store.

use maktab_protocol::web::frame::{Command, Op, SpanChange, Typed};
use maktab_protocol::web::scene::{SceneOp, TypeJoin, TypedText};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use std::rc::Rc;

/// Memory held by acknowledged operations per session (8 MiB). See [`Journal::cost`].
pub const JOURNAL_CAP_BYTES: usize = 8 * 1024 * 1024;

/// What a session was opened from. Never mutated, so a restarted worker can be given a
/// fresh copy and an unchanged export can return the original bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DocSource {
    Blank {
        rtl: bool,
    },
    /// A blank document of a format the engine writes itself, such as DOCX.
    New {
        format: LocalFormat,
        rtl: bool,
    },
    Bytes {
        format: LocalFormat,
        bytes: Rc<[u8]>,
    },
}

/// One acknowledged operation with the revision and state fingerprint it produced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub op: Op,
    pub next: u32,
    pub fingerprint: [u8; 32],
}

/// Bounded log of acknowledged operations with their original logical inputs.
#[derive(Clone, Debug)]
pub struct Journal {
    cap: usize,
    used: usize,
    reserved: usize,
    entries: Vec<Entry>,
    /// State before the first edit of the undo step that is being typed.
    step: [u8; 32],
}

/// The change `op` types on a slide or diagram.
fn typed(op: &Op) -> Option<&TypedText> {
    match &op.command {
        Command::SceneOp(SceneOp::Type(edit)) => Some(edit),
        _ => None,
    }
}

impl Default for Journal {
    fn default() -> Self {
        Self::new(JOURNAL_CAP_BYTES)
    }
}

impl Journal {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            reserved: 0,
            entries: Vec::new(),
            step: [0; 32],
        }
    }

    /// Memory one journaled operation holds: its entry plus the heap of its text. The
    /// cap bounds what the tab keeps, not the wire size, so thousands of tiny edits
    /// count as much as they cost. The spare capacity of the entry list itself is
    /// not counted.
    pub fn cost(op: &Op) -> usize {
        std::mem::size_of::<Entry>() + Self::heap(&op.command)
    }

    fn heap(command: &Command) -> usize {
        match command {
            Command::Text(edit) | Command::Type(Typed { edit, .. }) => edit.text.capacity(),
            Command::Sheet(edit) => edit.input.capacity(),
            Command::Pdf(edit) => edit.heap_bytes(),
            Command::Studio(edit) => edit.heap_bytes(),
            Command::Scene(_) => 0,
            Command::SceneOp(op) => op.heap_bytes(),
            Command::Doc(_) => 0,
            Command::Span(edit) => match &edit.change {
                SpanChange::Replace(text) | SpanChange::More(text) => text.capacity(),
                _ => 0,
            },
            Command::Within(_, command) | Command::Over(_, command) => {
                std::mem::size_of::<Command>() + Self::heap(command)
            }
            Command::Grid(edit) => match edit {
                maktab_protocol::web::sheet::GridEdit::SetInput { raw, .. }
                | maktab_protocol::web::sheet::GridEdit::Paste { text: raw, .. } => raw.capacity(),
                _ => 0,
            },
        }
    }

    /// Reserve room for an operation before it is sent. An edit that could not be
    /// journaled after acknowledgement must never leave the shell.
    pub fn reserve(&mut self, op: &Op) -> Result<usize, WebErrorCode> {
        let bytes = Self::cost(op);
        let total = self
            .used
            .checked_add(self.reserved)
            .and_then(|held| held.checked_add(bytes))
            .ok_or(WebErrorCode::Limit)?;
        if total > self.cap {
            return Err(WebErrorCode::Limit);
        }
        self.reserved += bytes;
        Ok(bytes)
    }

    /// Give back a reservation whose operation was rejected or lost.
    pub fn release(&mut self, reserved: usize) {
        self.reserved = self.reserved.saturating_sub(reserved);
    }

    /// Like [`Self::commit`], but typing that goes on where the last edit typed becomes
    /// part of its entry, so that a visit to a text costs its letters and not one entry
    /// for each. `before` is the state the edit was made to.
    ///
    /// Text typed and then taken back leaves something to redo, which one joined entry
    /// would not, so an edit that ends in the state its undo step began in stays apart.
    pub fn record(&mut self, reserved: usize, entry: Entry, before: [u8; 32]) {
        let goes_on = typed(&entry.op).is_some_and(|edit| {
            edit.join != TypeJoin::New
                && self
                    .entries
                    .last()
                    .and_then(|last| typed(&last.op))
                    .is_some_and(|last| last.place == edit.place)
        });
        if !goes_on {
            self.step = before;
        } else if entry.fingerprint != self.step {
            if let Some(last) = self.entries.last_mut() {
                let joined = typed(&last.op)
                    .zip(typed(&entry.op))
                    .and_then(|(last, edit)| last.then(edit));
                if let Some(joined) = joined {
                    let old = Self::cost(&last.op);
                    last.op.command = Command::SceneOp(SceneOp::Type(joined));
                    last.next = entry.next;
                    last.fingerprint = entry.fingerprint;
                    self.used = self.used.saturating_sub(old) + Self::cost(&last.op);
                    return self.release(reserved);
                }
            }
        }
        self.commit(reserved, entry);
    }

    /// Record an acknowledged operation against its reservation.
    pub fn commit(&mut self, reserved: usize, entry: Entry) {
        self.release(reserved);
        self.used += reserved;
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn remaining(&self) -> usize {
        self.cap - self.used - self.reserved
    }

    /// True once less than an eighth of the journal is left. The shell then prompts
    /// for a checkpoint or a save and reopen, before the journal is exhausted.
    pub fn needs_checkpoint(&self) -> bool {
        self.remaining() < self.cap / 8
    }

    /// Drop every entry after a verified lossless checkpoint or a save and reopen.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
        self.reserved = 0;
    }
}

/// Local, length-delimited recovery bundle: one JSON header line, the original bytes,
/// then each acknowledged operation and each pending draft as a `u32` length and its
/// canonical encoding. It contains document content, so it is only ever offered as an
/// explicit local download with a sensitive-content warning. It is never uploaded.
pub fn recovery_bundle(source: &DocSource, journal: &Journal, drafts: &[Op]) -> Vec<u8> {
    recovery_for_worker(source, journal, drafts, "")
}

pub(crate) fn recovery_for_worker(
    source: &DocSource,
    journal: &Journal,
    drafts: &[Op],
    worker: &str,
) -> Vec<u8> {
    let (format, original): (&str, &[u8]) = match source {
        DocSource::Blank { .. } => ("blank", &[]),
        DocSource::New { format, .. } => (format.as_str(), &[]),
        DocSource::Bytes { format, bytes } => (format.as_str(), bytes),
    };
    // Write the same sorted keys directly. Both recovery formats avoid
    // linking the recursive JSON value serializer into the launcher.
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Header<'a> {
        acknowledged: usize,
        format: &'a str,
        original_bytes: usize,
        pending: usize,
        release: &'a str,
        rtl: bool,
        version: u8,
        worker: &'a str,
    }
    let mut bundle = serde_json::to_vec(&Header {
        acknowledged: journal.len(),
        format,
        original_bytes: original.len(),
        pending: drafts.len(),
        release: maktab_protocol::web::frame::WEB_RELEASE,
        rtl: matches!(
            source,
            DocSource::Blank { rtl: true } | DocSource::New { rtl: true, .. }
        ),
        version: 2,
        worker,
    })
    .expect("recovery header contains only strings, counts and a flag");
    bundle.push(b'\n');
    bundle.extend_from_slice(original);
    let ops = journal
        .entries()
        .iter()
        .map(|entry| &entry.op)
        .chain(drafts);
    for op in ops {
        let bytes = op.to_bytes();
        bundle.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        bundle.extend_from_slice(&bytes);
    }
    bundle
}
