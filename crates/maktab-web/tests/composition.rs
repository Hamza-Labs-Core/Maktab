//! Native input events reconciled into committed edits (`S01-03`).
//!
//! Every browser order of the last `input` and `compositionend` must give exactly one
//! edit for a committed composition and none for a cancelled one. Telemetry redaction
//! is in `composition_telemetry.rs`.

use maktab_protocol::web::frame::TextEdit;
use maktab_web::overlay::{Outcome, Reconciler};

const BASE: &str = "\u{627}\u{628}";
const FINAL: &str = "\u{627}\u{628}\u{62A}";

/// A surface as the shell drives it: the committed text and a count of commits.
struct Surface {
    reconciler: Reconciler,
    committed: String,
    rev: u32,
    commits: Vec<(Option<u32>, TextEdit)>,
    conflicts: Vec<(u32, String)>,
}

impl Surface {
    fn new(text: &str) -> Self {
        Self {
            reconciler: Reconciler::new(),
            committed: text.to_owned(),
            rev: 0,
            commits: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    fn settle(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Ignore => {}
            Outcome::Commit { composition, edit } => {
                self.committed
                    .replace_range(edit.start as usize..edit.end as usize, &edit.text);
                self.rev += 1;
                self.commits.push((composition, edit));
            }
            Outcome::Conflict { composition, draft } => self.conflicts.push((composition, draft)),
        }
    }

    fn start(&mut self) -> u32 {
        self.reconciler.start(&self.committed, self.rev)
    }

    fn input(&mut self, value: &str) {
        let outcome = self.reconciler.input(value, &self.committed);
        self.settle(outcome);
    }

    fn end(&mut self, value: &str) {
        let outcome = self.reconciler.end(value, &self.committed, self.rev, true);
        self.settle(outcome);
    }

    fn blur(&mut self, value: &str) {
        let outcome = self.reconciler.blur(value, &self.committed, self.rev, true);
        self.settle(outcome);
    }
}

#[test]
fn end_before_input_commits_once() {
    let mut surface = Surface::new(BASE);
    let id = surface.start();
    assert!(surface.reconciler.is_composing());
    // Preedit updates stay with the browser.
    surface.input("\u{627}\u{628}t");
    surface.input(FINAL);
    assert!(surface.commits.is_empty());
    surface.end(FINAL);
    assert!(!surface.reconciler.is_composing());
    // The trailing input repeats the final value.
    surface.input(FINAL);
    surface.input(FINAL);
    assert_eq!(surface.commits.len(), 1);
    let (composition, edit) = &surface.commits[0];
    assert_eq!(*composition, Some(id));
    assert_eq!(
        (edit.start, edit.end, edit.text.as_str()),
        (4, 4, "\u{62A}")
    );
    assert_eq!(surface.committed, FINAL);
}

#[test]
fn input_before_end_commits_once() {
    let mut surface = Surface::new(BASE);
    surface.start();
    // The final input arrives while the composition is still open.
    surface.input(FINAL);
    assert!(surface.commits.is_empty());
    surface.end(FINAL);
    assert_eq!(surface.commits.len(), 1);
    assert_eq!(surface.committed, FINAL);
}

#[test]
fn a_cancelled_composition_commits_nothing() {
    let mut surface = Surface::new(BASE);
    surface.start();
    surface.input("\u{627}\u{628}x");
    surface.end(BASE);
    surface.input(BASE);
    assert!(surface.commits.is_empty() && surface.conflicts.is_empty());
    assert!(!surface.reconciler.is_composing());
    assert_eq!(surface.committed, BASE);
}

#[test]
fn blur_ends_an_open_composition_with_what_is_visible() {
    let mut surface = Surface::new(BASE);
    // Nothing is composing: focus leaving the surface changes nothing.
    surface.blur(BASE);
    assert!(surface.commits.is_empty());
    surface.start();
    surface.blur(FINAL);
    assert!(!surface.reconciler.is_composing());
    assert_eq!(surface.commits.len(), 1);
    // The browser's own end event after the blur is a repeat.
    surface.end(FINAL);
    surface.input(FINAL);
    assert_eq!(surface.commits.len(), 1);
    assert_eq!(surface.committed, FINAL);
}

#[test]
fn paste_and_events_that_cannot_be_cancelled_commit_one_edit_from_the_value() {
    let mut surface = Surface::new(BASE);
    // Pasted markup is ordinary text. It is carried as it is and never parsed.
    let pasted = format!("{BASE}<b onclick=x>&amp;</b>");
    surface.input(&pasted);
    assert_eq!(surface.commits.len(), 1);
    assert_eq!(surface.commits[0].0, None);
    assert_eq!(surface.commits[0].1.text, "<b onclick=x>&amp;</b>");
    // A deletion the shell could not intercept is read back from the value.
    surface.input(BASE);
    assert_eq!(surface.commits.len(), 2);
    let edit = &surface.commits[1].1;
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (4, 26, ""));
    assert_eq!(surface.committed, BASE);
}

#[test]
fn distinct_input_after_a_composition_is_its_own_edit() {
    let mut surface = Surface::new(BASE);
    let first = surface.start();
    surface.end(FINAL);
    surface.input(FINAL);
    surface.input(&format!("{FINAL}!"));
    let second = surface.start();
    surface.end(&format!("{FINAL}!\u{62B}"));
    assert_ne!(first, second);
    let kinds: Vec<Option<u32>> = surface.commits.iter().map(|commit| commit.0).collect();
    assert_eq!(kinds, [Some(first), None, Some(second)]);
    assert_eq!(surface.rev, 3);
}

#[test]
fn a_composed_vowel_mark_replaces_the_whole_cluster() {
    let mut surface = Surface::new("\u{628}");
    surface.start();
    surface.end("\u{628}\u{650}");
    let edit = &surface.commits[0].1;
    assert_eq!((edit.start, edit.end), (0, 2));
    assert_eq!(edit.text, "\u{628}\u{650}");
}

#[test]
fn text_that_changed_under_a_composition_keeps_the_draft_as_a_conflict() {
    // The text itself changed.
    let mut surface = Surface::new(BASE);
    let id = surface.start();
    surface.committed = "other".to_owned();
    surface.end(FINAL);
    assert!(surface.commits.is_empty());
    assert_eq!(surface.conflicts, [(id, "\u{62A}".to_owned())]);
    assert_eq!(surface.committed, "other");
    assert!(!surface.reconciler.is_composing());

    // Only the revision changed: the same text came back another way.
    let mut surface = Surface::new(BASE);
    let id = surface.start();
    surface.rev += 2;
    surface.end(FINAL);
    assert!(surface.commits.is_empty());
    assert_eq!(surface.conflicts, [(id, "\u{62A}".to_owned())]);

    // A cancelled composition is not a conflict, whatever happened meanwhile.
    let mut surface = Surface::new(BASE);
    surface.start();
    surface.committed = "other".to_owned();
    surface.end(BASE);
    assert!(surface.commits.is_empty() && surface.conflicts.is_empty());
}

#[test]
fn a_second_start_keeps_the_first_freeze_and_reset_drops_it() {
    let mut surface = Surface::new(BASE);
    let id = surface.start();
    surface.committed.push('x');
    assert_eq!(surface.start(), id);
    // The freeze is still the text of the first start, so this is a conflict.
    surface.end(FINAL);
    assert_eq!(surface.conflicts.len(), 1);

    let mut surface = Surface::new(BASE);
    surface.start();
    surface.reconciler.reset();
    assert!(!surface.reconciler.is_composing());
    // An end with no open composition is ordinary input.
    surface.end(FINAL);
    assert_eq!(surface.commits.len(), 1);
    assert_eq!(surface.commits[0].0, None);
}

#[test]
fn every_event_order_gives_one_edit_per_committed_composition() {
    // Each composition appends one letter. The orders differ in where the final
    // input lands and how often the final value is repeated.
    let orders: [&[&str]; 6] = [
        &["start", "end"],
        &["start", "input", "end"],
        &["start", "end", "input"],
        &["start", "input", "end", "input", "input"],
        &["start", "blur", "end"],
        &["start", "input", "blur", "input"],
    ];
    let mut surface = Surface::new("");
    let mut expected = String::new();
    for (round, order) in orders.iter().cycle().take(60).enumerate() {
        let cancelled = round % 5 == 4;
        let value = if cancelled {
            expected.clone()
        } else {
            format!("{expected}\u{628}\u{650}")
        };
        for event in *order {
            match *event {
                "start" => {
                    surface.start();
                }
                "input" => surface.input(&value),
                "end" => surface.end(&value),
                _ => surface.blur(&value),
            }
        }
        expected = value;
        assert_eq!(surface.committed, expected);
    }
    // 60 rounds, every fifth cancelled.
    assert_eq!(surface.commits.len(), 48);
    assert!(surface.conflicts.is_empty());
    assert!(surface
        .commits
        .iter()
        .all(|(composition, edit)| composition.is_some() && edit.text == "\u{628}\u{650}"));
}
