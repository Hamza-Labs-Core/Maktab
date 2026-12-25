//! S01-03 part 2, shell side: one paragraph of an engine document edited in place.
//!
//! The paragraph state machine, the accessibility decisions and the session's handling
//! of a file the engine writes are all sans-I/O, so they are driven here directly.
//! Every fixture is synthetic.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::frame::{
    marks, Caret, Command, DocEdit, FormatPatch, MarkRun, TextEdit, Typed,
};
use maktab_protocol::web::patch::{Affinity, PatchStatus, TextPoint};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_web::commands::shortcut_key;
use maktab_web::commands::{is_command_enabled, CommandId};
use maktab_web::files::{LocalSource, SaveDestination, SaveOutcome};
use maktab_web::graphemes::{surface_change, typed_surface_change, MAX_TYPED_SURFACE_CHANGE};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::nosos::document::{key_of, Intent, Key, Notice, RichDocument, Step, RUN_PAUSE_MS};
use maktab_web::nosos::semantics::{self, Mode};
use maktab_web::session::{InMemorySessionPort, PreparedSave, SessionSupervisor};

/// "Muhammadun ABC" as the story types it: letters carry their marks.
const ARABIC: &str = "\u{645}\u{64F}\u{62D}\u{64E}\u{645}\u{651}\u{64E}\u{62F}\u{64C} ABC";
const BASE: &str = "\u{627}\u{628}";
const COMPOSED: &str = "\u{627}\u{628}\u{62A}";

fn point(block: u32, byte: u32) -> TextPoint {
    TextPoint {
        block,
        byte,
        affinity: Affinity::Downstream,
    }
}

/// Blocks every synthetic caret reports.
const BLOCKS: u32 = 72;

fn caret(block: u32, byte: u32, text: &str) -> Caret {
    Caret {
        blocks: BLOCKS,
        point: point(block, byte),
        rtl: maktab_web::overlay::is_rtl_text(text),
        text: text.to_owned(),
        bounds: [96, 96 + 20 * block as i32, 624, 19],
        caret: [100, 96 + 20 * block as i32, 1, 19],
        runs: Vec::new(),
        list: None,
    }
}

/// A document with the caret placed in one of its paragraphs.
fn placed(_blocks: u32, block: u32, byte: u32, text: &str) -> RichDocument {
    let mut doc = RichDocument::new();
    let step = doc.place(point(block, byte));
    assert_eq!(step.intents, [Intent::Locate(point(block, byte))]);
    assert!(
        doc.surface().is_none(),
        "nothing is shown before the engine answers"
    );
    let step = doc.located(caret(block, byte, text));
    assert!(step.render && step.intents.is_empty());
    doc
}

fn edits(step: &Step) -> Vec<Command> {
    step.intents
        .iter()
        .filter_map(|intent| match intent {
            Intent::Edit(command) => Some(command.clone()),
            Intent::Locate(_) => None,
        })
        .collect()
}

fn locates(step: &Step) -> Vec<TextPoint> {
    step.intents
        .iter()
        .filter_map(|intent| match intent {
            Intent::Locate(point) => Some(*point),
            Intent::Edit(_) => None,
        })
        .collect()
}

fn text(block: u32, start: u32, end: u32, text: &str) -> Command {
    Command::Text(TextEdit {
        block,
        start,
        end,
        text: text.to_owned(),
    })
}

/// Acknowledge everything and answer the caret request that follows.
fn settle(doc: &mut RichDocument, paragraph: &str) {
    let step = doc.advanced(true);
    let wanted = locates(&step);
    assert_eq!(wanted.len(), 1, "one caret request per acknowledgement");
    let at = wanted[0];
    let byte = at.byte.min(paragraph.len() as u32);
    let step = doc.located(caret(at.block, byte, paragraph));
    assert!(step.render);
}

#[test]
fn the_surface_shows_the_paragraph_with_the_caret_in_utf16_units() {
    // Byte 18 is after the Arabic word: nine UTF-16 units.
    let doc = placed(3, 1, 18, ARABIC);
    let surface = doc.surface().unwrap();
    assert_eq!(surface.block, 1);
    assert_eq!(surface.text, ARABIC);
    assert!(surface.rtl && !surface.read_only);
    assert_eq!(surface.select, (9, 9));
    assert_eq!(surface.bounds, [96, 116, 624, 19]);
    assert_eq!(surface.blocks, BLOCKS);
    assert!(!doc.is_busy() && !doc.is_composing());
    assert_eq!(doc.wanted(), Some(point(1, 18)));
}

#[test]
fn typing_is_one_edit_per_input_and_the_caret_is_asked_for_again_once_acknowledged() {
    let mut doc = placed(2, 0, 3, "abc");
    let step = doc.input("abcd", (4, 4));
    assert_eq!(edits(&step), [text(0, 3, 3, "d")]);
    assert!(!step.render, "the surface the user types in is left alone");
    assert!(doc.is_busy());
    // The same value again is a repeat and commits nothing.
    assert_eq!(doc.input("abcd", (4, 4)), Step::default());

    // A caret that arrives before the acknowledgement is of the old paragraph.
    assert_eq!(doc.located(caret(0, 3, "abc")), Step::default());
    assert_eq!(doc.surface().unwrap().text, "abcd");
    // Still on their way: nothing is asked yet.
    assert_eq!(doc.advanced(false), Step::default());
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(0, 4)]);
    let step = doc.located(caret(0, 4, "abcd"));
    assert!(step.render);
    assert_eq!(doc.surface().unwrap().select, (4, 4));
    assert!(!doc.is_busy());

    // A deletion of a letter with its marks removes the whole cluster as one edit.
    let mut doc = placed(1, 0, 18, ARABIC);
    let shorter = format!("{}{}", &ARABIC[..14], &ARABIC[18..]);
    let step = doc.input(&shorter, (7, 7));
    assert_eq!(edits(&step), [text(0, 14, 18, "")]);
    assert_eq!(doc.wanted(), Some(point(0, 14)));
}

#[test]
fn a_composition_commits_once_in_every_event_order_and_never_when_cancelled() {
    type Script = fn(&mut RichDocument) -> Vec<Step>;
    let orders: [(&str, Script); 4] = [
        ("end then input", |doc| {
            vec![
                doc.composition_end(COMPOSED, (3, 3)),
                doc.input(COMPOSED, (3, 3)),
            ]
        }),
        ("input then end", |doc| {
            vec![
                doc.input(COMPOSED, (3, 3)),
                doc.composition_end(COMPOSED, (3, 3)),
            ]
        }),
        ("end, input twice", |doc| {
            vec![
                doc.composition_end(COMPOSED, (3, 3)),
                doc.input(COMPOSED, (3, 3)),
                doc.input(COMPOSED, (3, 3)),
            ]
        }),
        ("blur", |doc| {
            vec![doc.blur(COMPOSED, (3, 3)), doc.input(COMPOSED, (3, 3))]
        }),
    ];
    for (name, script) in orders {
        let mut doc = placed(1, 0, 4, BASE);
        doc.composition_start();
        assert!(doc.is_composing());
        // Pre-edit text never reaches the engine, and no key is handled meanwhile.
        assert_eq!(
            doc.input("\u{627}\u{628}t", (3, 3)),
            Step::default(),
            "{name}"
        );
        for key in [Key::Enter, Key::Backspace, Key::Bold, Key::Undo, Key::Up] {
            assert_eq!(doc.key(key, (3, 3)), Step::default(), "{name}");
        }
        assert_eq!(doc.undo(), Step::default());
        let sent: Vec<Command> = script(&mut doc).iter().flat_map(edits).collect();
        assert_eq!(sent, [text(0, 4, 4, "\u{62A}")], "{name}");
        assert!(!doc.is_composing());
        assert_eq!(doc.surface().unwrap().text, COMPOSED);
    }

    // Cancelled: the surface is back at the committed text and nothing is sent.
    let mut doc = placed(1, 0, 4, BASE);
    doc.composition_start();
    assert_eq!(doc.input("\u{627}\u{628}t", (3, 3)), Step::default());
    assert_eq!(doc.composition_end(BASE, (2, 2)), Step::default());
    assert_eq!(doc.input(BASE, (2, 2)), Step::default());
    assert!(!doc.is_busy() && doc.draft().is_none());
}

#[test]
fn a_caret_never_replaces_a_composing_surface() {
    let mut doc = placed(2, 0, 4, BASE);
    doc.composition_start();
    assert_eq!(doc.located(caret(1, 0, "other")), Step::default());
    assert_eq!(doc.place(point(1, 0)), Step::default());
    assert_eq!(doc.surface().unwrap().block, 0);
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(edits(&step), [text(0, 4, 4, "\u{62A}")]);
}

#[test]
fn enter_splits_at_the_caret_and_backspace_at_the_start_joins() {
    let mut doc = placed(3, 1, 6, "Second paragraph");
    let step = doc.key(Key::Enter, (6, 6));
    assert!(step.handled && step.render);
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Split {
            block: 1,
            offset: 6
        })]
    );
    // The rest is the new paragraph, with the caret leading it, before any answer.
    let surface = doc.surface().unwrap();
    assert_eq!((surface.block, surface.text.as_str()), (2, " paragraph"));
    assert_eq!(
        surface.blocks,
        BLOCKS + 1,
        "the new paragraph is counted at once"
    );
    assert_eq!(surface.select, (0, 0));
    assert_eq!(doc.wanted(), Some(point(2, 0)));
    // Typing straight away lands in the new paragraph.
    let step = doc.input("x paragraph", (1, 1));
    assert_eq!(edits(&step), [text(2, 0, 0, "x")]);
    settle(&mut doc, "x paragraph");
    assert_eq!(doc.surface().unwrap().select, (1, 1));

    // Enter over a selection removes it first, as its own edit.
    let mut doc = placed(3, 0, 0, "one two three");
    let step = doc.key(Key::Enter, (3, 7));
    assert_eq!(
        edits(&step),
        [
            text(0, 3, 7, ""),
            Command::Doc(DocEdit::Split {
                block: 0,
                offset: 3
            })
        ]
    );
    assert_eq!(doc.surface().unwrap().text, " three");

    // Backspace inside the paragraph is native text input.
    let mut doc = placed(3, 2, 5, " tail");
    assert_eq!(doc.key(Key::Backspace, (5, 5)), Step::default());
    assert_eq!(doc.key(Key::Backspace, (0, 3)), Step::default());
    // At its start it joins the paragraph before, whose text only the engine has.
    let step = doc.key(Key::Backspace, (0, 0));
    assert!(step.handled);
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::MergePrevious { block: 2 })]
    );
    assert!(
        doc.surface().unwrap().read_only,
        "typing waits for the joined text"
    );
    assert!(doc.input("x tail", (1, 1)).intents.is_empty());
    let step = doc.advanced(true);
    let asked = locates(&step);
    assert_eq!((asked[0].block, asked[0].byte), (1, u32::MAX));
    // The engine answers with the end of the joined paragraph. The caret belongs
    // where the two met, so it is asked for once more.
    let step = doc.located(caret(1, 11, "Second tail"));
    assert_eq!(locates(&step), [point(1, 6)]);
    let step = doc.located(caret(1, 6, "Second tail"));
    assert!(step.render);
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.block, surface.select, surface.read_only),
        (1, (6, 6), false)
    );

    // The first paragraph has nothing before it.
    let mut doc = placed(3, 0, 0, "first");
    assert_eq!(doc.key(Key::Backspace, (0, 0)), Step::default());
}

#[test]
fn arrows_leave_the_paragraph_only_at_its_ends_and_skip_what_holds_no_caret() {
    let mut doc = placed(4, 1, 0, "middle");
    assert_eq!(doc.key(Key::Up, (3, 3)), Step::default());
    assert_eq!(doc.key(Key::Down, (3, 3)), Step::default());
    let step = doc.key(Key::Down, (6, 6));
    assert!(step.handled);
    assert_eq!(locates(&step), [point(2, 0)]);
    // Block 2 is a table: the search goes on in the same direction.
    let step = doc.locate_failed(WebErrorCode::Unsupported);
    assert_eq!(locates(&step), [point(3, 0)]);
    // Past the last block there is nowhere to go, and the caret stays.
    let step = doc.locate_failed(WebErrorCode::Conflict);
    assert!(step.intents.is_empty() && step.render);
    assert_eq!(doc.surface().unwrap().block, 1);
    assert!(!doc.surface().unwrap().read_only);

    let step = doc.key(Key::Up, (0, 0));
    let asked = locates(&step);
    assert_eq!(
        (asked[0].block, asked[0].byte, asked[0].affinity),
        (0, u32::MAX, Affinity::Upstream)
    );
    doc.located(caret(0, 5, "first"));
    assert_eq!(doc.surface().unwrap().select, (5, 5));
    // The first paragraph has none above it. Below the last one the engine has no
    // block, and the caret stays where it is.
    assert_eq!(doc.key(Key::Up, (0, 0)), Step::default());
    let mut doc = placed(4, 3, 4, "last");
    let step = doc.key(Key::Down, (4, 4));
    assert_eq!(locates(&step), [point(4, 0)]);
    let step = doc.locate_failed(WebErrorCode::Conflict);
    assert!(step.intents.is_empty());
    assert_eq!(doc.surface().unwrap().block, 3);

    // A paragraph too long to edit in place says so.
    let mut doc = placed(4, 1, 0, "middle");
    doc.place(point(2, 0));
    let step = doc.locate_failed(WebErrorCode::Limit);
    assert_eq!(step.notice, Some(Notice::TooLong));
    assert_eq!(doc.surface().unwrap().block, 1);
}

#[test]
fn formatting_covers_whole_clusters_and_needs_a_selection() {
    let bold = FormatPatch {
        bold: Some(true),
        italic: None,
        underline: None,
    };
    let mut doc = placed(1, 0, 0, ARABIC);
    // A caret after a word, not inside it, formats nothing yet: bold waits for the
    // text typed next, and the key is still not typed. Inside a word it formats the
    // word, as Word does.
    let step = doc.key(Key::Bold, (9, 9));
    assert!(step.handled && step.intents.is_empty());
    assert_eq!(doc.marks((9, 9)), marks::BOLD);
    doc.moved();
    let step = doc.key(Key::Bold, (2, 2));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Format {
            block: 0,
            start: 0,
            end: 18,
            patch: bold
        })]
    );
    let mut doc = placed(1, 0, 0, ARABIC);
    // UTF-16 units 1..3 start and end inside clusters. The range grows to cover them.
    let step = doc.key(Key::Bold, (1, 3));
    assert!(step.handled);
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Format {
            block: 0,
            start: 0,
            end: 8,
            patch: bold
        })]
    );
    assert_eq!(
        doc.surface().unwrap().text,
        ARABIC,
        "formatting changes no text"
    );
    for (key, patch) in [
        (
            Key::Italic,
            FormatPatch {
                bold: None,
                italic: Some(true),
                underline: None,
            },
        ),
        (
            Key::Underline,
            FormatPatch {
                bold: None,
                italic: None,
                underline: Some(true),
            },
        ),
    ] {
        let step = doc.key(key, (10, 13));
        assert_eq!(
            edits(&step),
            [Command::Doc(DocEdit::Format {
                block: 0,
                start: 19,
                end: 22,
                patch
            })]
        );
    }
    // The toolbar clears all three at once. An empty patch is not an edit.
    let plain = FormatPatch {
        bold: Some(false),
        italic: Some(false),
        underline: Some(false),
    };
    assert_eq!(edits(&doc.format(plain, (10, 13))).len(), 1);
    assert_eq!(
        doc.format(FormatPatch::default(), (10, 13)),
        Step::default()
    );
}

#[test]
fn undo_and_redo_read_the_paragraph_again_and_a_refusal_restores_it() {
    let mut doc = placed(2, 1, 3, "abc");
    let step = doc.key(Key::Undo, (3, 3));
    assert!(step.handled && step.render);
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Undo)]);
    assert!(doc.surface().unwrap().read_only);
    // Typed while the document is unknown: not sent, and the surface is restored.
    let step = doc.input("abcX", (4, 4));
    assert!(step.intents.is_empty() && step.render);
    settle(&mut doc, "ab");
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.text.as_str(), surface.select, surface.read_only),
        ("ab", (2, 2), false)
    );

    let step = doc.key(Key::Redo, (2, 2));
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Redo)]);
    // Nothing to redo: the engine refuses, nothing is announced, the text is read again.
    let step = doc.rejected(WebErrorCode::Conflict);
    assert_eq!(step.notice, None);
    assert_eq!(locates(&step), [point(1, 2)]);
    doc.located(caret(1, 2, "ab"));
    assert!(!doc.is_busy());

    // Undo took the paragraph away: the nearest one before it is found.
    let mut doc = placed(3, 2, 0, "third");
    doc.undo();
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(2, 0)]);
    let step = doc.locate_failed(WebErrorCode::Unsupported);
    let asked = locates(&step);
    assert_eq!((asked[0].block, asked[0].byte), (1, u32::MAX));
    doc.located(caret(1, 6, "second"));
    assert_eq!(doc.surface().unwrap().block, 1);

    // A refused edit is announced, and what the surface assumed is thrown away.
    let mut doc = placed(2, 0, 3, "abc");
    doc.input("abcd", (4, 4));
    let step = doc.rejected(WebErrorCode::Limit);
    assert_eq!(step.notice, Some(Notice::Rejected));
    assert_eq!(locates(&step), [point(0, 3)]);
    doc.located(caret(0, 3, "abc"));
    assert_eq!(doc.surface().unwrap().text, "abc");
}

#[test]
fn a_worker_restart_voids_geometry_keeps_the_composition_and_restores_the_caret() {
    // A trap after an acknowledged edit: the caret returns to its logical position.
    let mut doc = placed(2, 1, 3, "abc");
    doc.input("abcd", (4, 4));
    settle(&mut doc, "abcd");
    assert!(doc.suspend().render);
    assert!(doc.surface().unwrap().read_only);
    // Geometry of the dead worker is refused, and nothing is asked of it.
    assert_eq!(doc.located(caret(1, 0, "stale")), Step::default());
    assert!(doc.place(point(0, 0)).intents.is_empty());
    assert!(doc.advanced(true).intents.is_empty());
    let step = doc.resume();
    assert_eq!(locates(&step), [point(0, 0)]);
    doc.located(caret(0, 0, "first"));
    assert!(!doc.surface().unwrap().read_only);

    // A trap during pre-edit: the composition goes on in the surface. When it ends
    // the document may have changed, so the text is kept as a draft, not applied.
    let mut doc = placed(1, 0, 4, BASE);
    doc.composition_start();
    doc.suspend();
    assert!(doc.is_composing());
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert!(
        edits(&step).is_empty(),
        "nothing is applied without confirmation"
    );
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some("\u{62A}"));
    // Not while the worker is away, and not before the paragraph is known again.
    assert_eq!(doc.apply_draft((2, 2)), Step::default());
    let step = doc.resume();
    assert_eq!(locates(&step), [point(0, 4)]);
    assert_eq!(doc.apply_draft((2, 2)), Step::default());
    doc.located(caret(0, 4, BASE));
    assert_eq!(doc.draft(), Some("\u{62A}"));

    // Confirmed: one edit, so one undo takes the whole recovered composition back.
    let step = doc.apply_draft((2, 2));
    assert_eq!(edits(&step), [text(0, 4, 4, "\u{62A}")]);
    assert!(doc.draft().is_none());
    assert_eq!(doc.surface().unwrap().text, COMPOSED);
    assert_eq!(doc.surface().unwrap().select, (3, 3));
    settle(&mut doc, COMPOSED);
    let step = doc.undo();
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Undo)]);

    // Dropped instead: nothing is sent.
    let mut doc = placed(1, 0, 4, BASE);
    doc.composition_start();
    doc.suspend();
    doc.composition_end(COMPOSED, (3, 3));
    let step = doc.discard_draft();
    assert!(step.intents.is_empty() && doc.draft().is_none());

    // A trap right before the acknowledgement: the count of edits in flight is
    // forgotten with the worker, and the engine's replayed text is what is shown.
    let mut doc = placed(1, 0, 3, "abc");
    doc.input("abcd", (4, 4));
    doc.suspend();
    let step = doc.resume();
    assert_eq!(locates(&step), [point(0, 4)]);
    doc.located(caret(0, 3, "abc"));
    assert_eq!(doc.surface().unwrap().text, "abc");
    assert!(!doc.is_busy());
}

#[test]
fn focus_without_a_pointer_starts_at_the_first_paragraph_that_holds_a_caret() {
    let mut doc = RichDocument::new();
    let step = doc.enter();
    assert_eq!(locates(&step), [point(0, 0)]);
    // The document opens with a table.
    let step = doc.locate_failed(WebErrorCode::Unsupported);
    assert_eq!(locates(&step), [point(1, 0)]);
    doc.located(caret(1, 0, "text"));
    assert_eq!(doc.surface().unwrap().block, 1);
    // Focus coming back changes nothing.
    assert_eq!(doc.enter(), Step::default());
    doc.reset();
    assert!(doc.surface().is_none() && doc.wanted().is_none());

    // Focus that arrives before the worker is ready is remembered, and asked then.
    doc.suspend();
    let step = doc.enter();
    assert!(step.intents.is_empty());
    assert!(doc.is_busy() && doc.surface().is_none());
    let step = doc.resume();
    assert_eq!(locates(&step), [point(0, 0)]);
    doc.located(caret(0, 0, "text"));
    assert!(!doc.is_busy());
}

#[test]
fn text_typed_before_the_first_caret_goes_in_at_that_caret() {
    // Right after opening: the first paragraph is asked for, and the answer is late.
    let mut doc = RichDocument::new();
    doc.enter();
    assert_eq!(doc.input("E", (1, 1)), Step::default());
    assert_eq!(doc.input("Ed", (2, 2)), Step::default());
    assert_eq!(doc.ahead(), "Ed");
    assert!(doc.is_busy(), "a save waits for it");
    let step = doc.located(caret(0, 0, "First"));
    assert_eq!(edits(&step), [text(0, 0, 0, "Ed")], "one edit, one undo");
    assert!(step.render && doc.ahead().is_empty());
    let surface = doc.surface().unwrap();
    assert_eq!((surface.text.as_str(), surface.select), ("EdFirst", (2, 2)));
    // Typing goes on from there.
    let step = doc.input("EdiFirst", (3, 3));
    assert_eq!(edits(&step), [text(0, 2, 2, "i")]);
    settle(&mut doc, "EdiFirst");
    assert!(!doc.is_busy());

    // After a press on the page it goes where the press was, also through a restart
    // once the place is known.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.input(BASE, (2, 2));
    assert_eq!(locates(&doc.place(point(1, 3))), [point(1, 3)]);
    doc.suspend();
    assert_eq!(doc.ahead(), BASE);
    assert_eq!(locates(&doc.resume()), [point(1, 3)]);
    let step = doc.located(caret(1, 3, "abc"));
    assert_eq!(edits(&step), [text(1, 3, 3, BASE)]);

    // A line ending makes a paragraph, which is read back from the engine.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("a\nb", (3, 3));
    let step = doc.located(caret(0, 0, "First"));
    assert_eq!(edits(&step), [text(0, 0, 0, "a\nb")]);
    assert!(doc.surface().unwrap().read_only);

    // What was taken back before the caret came is no edit.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("E", (1, 1));
    doc.input("", (0, 0));
    let step = doc.located(caret(0, 0, "First"));
    assert!(edits(&step).is_empty() && !doc.is_busy());

    // Another document gets nothing of it.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("secret", (6, 6));
    doc.reset();
    doc.enter();
    assert!(edits(&doc.located(caret(0, 0, "First"))).is_empty());
}

#[test]
fn text_typed_after_a_press_the_worker_never_answers_is_shown_for_review() {
    // The worker stops with the press unanswered. No caret comes after the restart.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.input("Edited", (6, 6));
    let step = doc.suspend();
    assert!(step.render);
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some("Edited"));
    assert!(doc.resume().intents.is_empty());
    assert!(!doc.is_busy(), "a save is possible again");

    // The press comes while the worker restarts: it asks nothing.
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.pressed(false);
    let step = doc.input("E", (1, 1));
    assert_eq!(step.notice, Some(Notice::Conflict));
    // Said once. Every letter joins the text.
    assert_eq!(doc.input("d", (1, 1)).notice, None);
    assert_eq!(doc.draft(), Some("Ed"));
    doc.resume();
    assert!(!doc.is_busy());

    // A word is composed when the worker stops: it is shown when the word is done.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.input("a ", (2, 2));
    doc.composition_start();
    assert_eq!(doc.suspend().notice, None);
    doc.resume();
    let step = doc.composition_end(&format!("a {COMPOSED}"), (5, 5));
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some(format!("a {COMPOSED}").as_str()));
    assert!(doc.ahead().is_empty() && !doc.is_busy());
}

#[test]
fn text_typed_ahead_goes_to_the_last_of_two_early_presses() {
    // The answer to the first press comes before the one to the second.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.pressed(true);
    doc.input("Edited", (6, 6));
    doc.place(point(0, 1));
    assert_eq!(doc.located(caret(0, 1, "First")), Step::default());
    doc.place(point(1, 2));
    let step = doc.located(caret(1, 2, "Last"));
    assert_eq!(edits(&step), [text(1, 2, 2, "Edited")]);

    // Both places are known before the first caret comes.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.pressed(true);
    doc.input("Edited", (6, 6));
    doc.place(point(0, 1));
    doc.place(point(1, 2));
    assert_eq!(doc.located(caret(0, 1, "First")), Step::default());
    let step = doc.located(caret(1, 2, "Last"));
    assert_eq!(edits(&step), [text(1, 2, 2, "Edited")]);

    // The second press finds no text: the first place counts, and is asked for again.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.pressed(true);
    doc.input("Edited", (6, 6));
    doc.place(point(0, 1));
    doc.located(caret(0, 1, "First"));
    assert_eq!(locates(&doc.missed()), [point(0, 1)]);
    let step = doc.located(caret(0, 1, "First"));
    assert_eq!(edits(&step), [text(0, 1, 1, "Edited")]);
}

#[test]
fn a_word_composed_before_the_first_caret_is_kept() {
    // The caret comes while the word is composed. It is dropped, and asked for again.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("a ", (2, 2));
    doc.composition_start();
    let value = format!("a {COMPOSED}");
    doc.input(&value, (5, 5));
    assert_eq!(doc.located(caret(0, 0, "First")), Step::default());
    let step = doc.composition_end(&value, (5, 5));
    assert_eq!(locates(&step), [point(0, 0)]);
    assert!(doc.draft().is_none() && step.notice.is_none());
    let step = doc.located(caret(0, 0, "First"));
    assert_eq!(edits(&step), [text(0, 0, 0, &value)]);

    // The answer to a press comes meanwhile: the word goes where the press was, or
    // waits for review when there is no text.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.composition_start();
    assert_eq!(doc.place(point(1, 3)), Step::default());
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(locates(&step), [point(1, 3)]);
    let step = doc.located(caret(1, 3, "abc"));
    assert_eq!(edits(&step), [text(1, 3, 3, COMPOSED)]);
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.composition_start();
    assert_eq!(doc.missed(), Step::default());
    doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(doc.draft(), Some(COMPOSED));

    // A cancelled one leaves what was typed before it, and the caret still comes.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.composition_start();
    doc.located(caret(0, 0, "First"));
    let step = doc.composition_end("", (0, 0));
    assert_eq!(locates(&step), [point(0, 0)]);
    assert!(edits(&doc.located(caret(0, 0, "First"))).is_empty());
}

#[test]
fn text_typed_ahead_with_no_paragraph_to_go_to_waits_for_review() {
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("Edited", (6, 6));
    // A table only: the search ends past the last block.
    doc.locate_failed(WebErrorCode::Unsupported);
    assert_eq!(doc.ahead(), "Edited");
    let step = doc.locate_failed(WebErrorCode::Conflict);
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert!(step.render && doc.ahead().is_empty() && !doc.is_busy());
    assert_eq!(doc.draft(), Some("Edited"));

    // What is typed after that joins it, and is not hidden either. Then a press finds text.
    let step = doc.input("!", (1, 1));
    assert!(step.render && !doc.is_busy());
    assert_eq!(doc.draft(), Some("Edited!"));
    doc.place(point(0, 2));
    doc.located(caret(0, 2, "ab"));
    assert_eq!(edits(&doc.apply_draft((2, 2))), [text(0, 2, 2, "Edited!")]);

    // The same after a press where there is no text.
    let mut doc = RichDocument::new();
    doc.pressed(true);
    doc.input("Edited", (6, 6));
    assert_eq!(doc.missed().notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some("Edited"));
    // With a caret, or one on its way, such a press changes nothing.
    assert_eq!(placed(1, 0, 0, "abc").missed(), Step::default());
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("Edited", (6, 6));
    assert_eq!(doc.missed(), Step::default());
    assert_eq!(doc.ahead(), "Edited");

    // A paragraph that went away under the caret is not text somebody typed ahead.
    let mut doc = placed(1, 0, 0, "old");
    doc.undo();
    doc.advanced(true);
    doc.locate_failed(WebErrorCode::Conflict);
    assert!(doc.surface().is_none() && doc.ahead().is_empty());
    assert!(doc.draft().is_none());
}

#[test]
fn the_overlay_is_the_only_textbox_and_sits_on_its_paragraph() {
    assert_eq!(semantics::mode(false, false, false), None);
    assert_eq!(semantics::mode(true, false, true), None);
    assert_eq!(semantics::mode(true, true, false), Some(Mode::Editing));
    assert_eq!(semantics::mode(true, false, false), Some(Mode::Reading));
    assert_eq!(Mode::Editing.as_str(), "editing");
    // Exactly one of the two surfaces is the textbox.
    assert_eq!(semantics::textbox_id(true), "caretOverlay");
    assert_eq!(semantics::textbox_id(false), "editorSurface");

    let doc = placed(3, 1, 0, ARABIC);
    let surface = doc.surface().unwrap();
    // Scrolled by 100: the paragraph at 116 is 16 below the top, plus the border.
    assert_eq!(
        semantics::overlay_style(Some(&surface), 100),
        "left:97px;top:17px;width:624px;height:19px;font-size:14px;line-height:19px"
    );
    // Without a paragraph the overlay takes no room and stays focusable.
    assert!(semantics::overlay_style(None, 0).contains("opacity:0"));
    // A narrow right-to-left paragraph widens to its left.
    let mut narrow = surface.clone();
    narrow.bounds = [600, 96, 20, 19];
    assert!(
        semantics::overlay_style(Some(&narrow), 0).starts_with("left:461px;top:97px;width:160px")
    );
    assert_eq!(semantics::lang(ARABIC), Some("ar"));
    assert_eq!(semantics::lang("Second"), None);
    assert_eq!(
        (semantics::dir(true), semantics::dir(false)),
        ("rtl", "ltr")
    );

    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    assert_eq!(
        semantics::paragraph_label(&en.rich_paragraph_label, Locale::En, 1, 72),
        "Paragraph 2 of 72"
    );
    assert_eq!(
        semantics::paragraph_label(&ar.rich_paragraph_label, Locale::Ar, 1, 72),
        "\u{627}\u{644}\u{641}\u{642}\u{631}\u{629} 2 \u{645}\u{646} 72"
    );
    // A stale count never reads "3 of 2".
    assert_eq!(
        semantics::paragraph_label(&en.rich_paragraph_label, Locale::En, 2, 2),
        "Paragraph 3 of 3"
    );

    // The caret is scrolled into view only when it is outside it.
    assert_eq!(semantics::scroll_into_view([0, 300, 1, 19], 0, 560), None);
    assert_eq!(
        semantics::scroll_into_view([0, 700, 1, 19], 0, 560),
        Some(183)
    );
    assert_eq!(
        semantics::scroll_into_view([0, 300, 1, 19], 500, 560),
        Some(276)
    );
    assert_eq!(
        semantics::scroll_into_view([0, 10, 1, 19], 500, 560),
        Some(0)
    );
}

fn download(sup: &mut SessionSupervisor<InMemorySessionPort>) -> Result<Vec<u8>, WebErrorCode> {
    match sup.prepare_save(SaveDestination::DownloadFallback) {
        PreparedSave::DownloadOffered {
            ticket,
            filename,
            mime_type,
            bytes,
        } => {
            sup.complete_save(
                ticket,
                SaveOutcome::DownloadOffered {
                    filename,
                    mime_type,
                    byte_len: bytes.len(),
                },
            );
            Ok(bytes)
        }
        PreparedSave::Outcome(SaveOutcome::Failed(code)) => Err(code),
        other => panic!("unexpected save result: {other:?}"),
    }
}

#[test]
fn a_blank_document_is_a_docx_the_engine_writes_before_it_can_be_saved() {
    let blank = LocalSource::blank(WebEngine::Nosos, "Untitled.docx");
    assert_eq!(blank.format, LocalFormat::Docx);
    assert!(!blank.can_edit_text() && !blank.can_export());
    // A quick note stays plain text.
    assert_eq!(
        LocalSource::blank(WebEngine::Nosos, "Untitled.txt").format,
        LocalFormat::PlainText
    );

    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    sup.launch_engine(WebEngine::Nosos, "Untitled.docx")
        .unwrap();
    let save = |sup: &SessionSupervisor<InMemorySessionPort>| {
        is_command_enabled(CommandId::SaveCopy, sup.command_context(false))
    };
    // Until the engine says it edits the document, there is nothing to save.
    assert!(!save(&sup));
    assert_eq!(download(&mut sup), Err(WebErrorCode::UnsafeExport));
    assert_eq!(sup.record_engine_edit(), Err(WebErrorCode::UnsafeExport));
    assert_eq!(
        sup.record_engine_draft(0, b"PK-file".to_vec()),
        Err(WebErrorCode::UnsafeExport)
    );

    sup.set_engine_writer(true);
    assert!(sup.engine_writer() && sup.engine_draft_stale());
    // The engine has not written the empty document yet.
    assert!(!save(&sup));
    assert_eq!(download(&mut sup), Err(WebErrorCode::Conflict));
    sup.record_engine_draft(0, b"PK-empty".to_vec()).unwrap();
    assert!(save(&sup) && !sup.state().is_dirty());
    assert_eq!(download(&mut sup).unwrap(), b"PK-empty");

    // An acknowledged edit makes it dirty at once, and unsaveable until the engine
    // has written that revision.
    assert_eq!(sup.record_engine_edit(), Ok(1));
    assert!(sup.state().is_dirty() && sup.engine_draft_stale() && !save(&sup));
    assert_eq!(download(&mut sup), Err(WebErrorCode::Conflict));
    // A file of an older revision, or an empty one, is never kept.
    assert_eq!(sup.record_engine_edit(), Ok(2));
    assert_eq!(
        sup.record_engine_draft(1, b"PK-one".to_vec()),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        sup.record_engine_draft(2, Vec::new()),
        Err(WebErrorCode::Conflict)
    );
    assert!(sup.engine_draft_stale());
    sup.record_engine_draft(2, b"PK-two".to_vec()).unwrap();
    assert!(save(&sup));
    assert_eq!(download(&mut sup).unwrap(), b"PK-two");
    assert_eq!(sup.draft_bytes(), b"PK-two");

    // Closing forgets the engine writer with the document.
    sup.close_document(true).unwrap();
    assert!(!sup.engine_writer());
    sup.launch_engine(WebEngine::Nosos, "Untitled.txt").unwrap();
    sup.set_engine_writer(true);
    assert!(!sup.engine_writer(), "plain text is the shell's own text");
    assert_eq!(sup.record_engine_edit(), Err(WebErrorCode::UnsafeExport));
}

#[test]
fn an_opened_docx_saves_its_original_until_edited_and_then_the_engines_file() {
    let original = b"PK\x03\x04 original package".to_vec();
    let source = LocalSource::from_bytes(
        "report.docx",
        &original,
        0,
        maktab_web::files::PickerMode::Input,
        false,
        maktab_protocol::web::DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    sup.enqueue_sources([source]).unwrap();
    assert!(!sup.editable(), "a package is never edited as text");
    assert!(sup.record_edit(b"flattened".to_vec()).is_err());

    sup.set_engine_writer(true);
    assert!(!sup.engine_draft_stale());
    // Untouched: the original bytes, byte for byte.
    assert_eq!(download(&mut sup).unwrap(), original);
    assert_eq!(sup.record_engine_edit(), Ok(1));
    assert_eq!(download(&mut sup), Err(WebErrorCode::Conflict));
    sup.record_engine_draft(1, b"PK edited".to_vec()).unwrap();
    assert_eq!(download(&mut sup).unwrap(), b"PK edited");
    // The original is still what a recovery copy starts from.
    assert_eq!(sup.active_source().unwrap().original_bytes, original);
}

fn typed(block: u32, at: u32, text: &str) -> Command {
    typed_with(block, at, text, true, FormatPatch::default())
}

fn typed_with(block: u32, at: u32, text: &str, join: bool, format: FormatPatch) -> Command {
    Command::Type(Typed {
        edit: TextEdit {
            block,
            start: at,
            end: at,
            text: text.to_owned(),
        },
        join,
        format,
    })
}

#[test]
fn a_typing_run_is_one_undo_step_until_a_pause_a_move_or_a_new_word() {
    let mut doc = placed(1, 0, 0, "");
    doc.tick(10_000);
    // The first character starts the run, the next ones join it.
    assert_eq!(edits(&doc.input("a", (1, 1))), [text(0, 0, 0, "a")]);
    assert_eq!(edits(&doc.input("ab", (2, 2))), [typed(0, 1, "b")]);
    // A space ends the word and stays in its step.
    assert_eq!(edits(&doc.input("ab ", (3, 3))), [typed(0, 2, " ")]);
    // The next word is a new step.
    assert_eq!(edits(&doc.input("ab c", (4, 4))), [text(0, 3, 3, "c")]);
    // A pause ends the run.
    doc.tick(10_000 + RUN_PAUSE_MS + 1);
    assert_eq!(edits(&doc.input("ab cd", (5, 5))), [text(0, 4, 4, "d")]);
    assert_eq!(edits(&doc.input("ab cde", (6, 6))), [typed(0, 5, "e")]);
    // So does moving the caret, even back to where it was.
    doc.moved();
    assert_eq!(edits(&doc.input("ab cdef", (7, 7))), [text(0, 6, 6, "f")]);
    // Typing somewhere else in the paragraph is not part of the run.
    assert_eq!(edits(&doc.input("xab cdef", (1, 1))), [text(0, 0, 0, "x")]);
    // A deletion, or a paste of several characters, is a step of its own and ends it.
    assert_eq!(edits(&doc.input("ab cdef", (0, 0))), [text(0, 0, 1, "")]);
    assert_eq!(edits(&doc.input("yab cdef", (1, 1))), [text(0, 0, 0, "y")]);
    assert_eq!(
        edits(&doc.input("yzzab cdef", (3, 3))),
        [text(0, 1, 1, "zz")]
    );
    assert_eq!(
        edits(&doc.input("yzzwab cdef", (4, 4))),
        [text(0, 3, 3, "w")]
    );
    // A key the document handles ends it too.
    settle(&mut doc, "yzzwab cdef");
    doc.key(Key::Undo, (4, 4));
    settle(&mut doc, "yzzwab cdef");
    assert_eq!(
        edits(&doc.input("yzzwqab cdef", (5, 5))),
        [text(0, 4, 4, "q")]
    );
    // An Arabic letter with its marks is one character.
    let mut doc = placed(1, 0, 0, "");
    doc.input("\u{628}", (1, 1));
    assert_eq!(
        edits(&doc.input("\u{628}\u{645}\u{64F}", (3, 3))),
        [typed(0, 2, "\u{645}\u{64F}")]
    );
}

fn formatted(block: u32, text: &str, runs: &[(u32, u8)], list: Option<u8>) -> Caret {
    Caret {
        runs: runs
            .iter()
            .map(|&(end, marks)| MarkRun { end, marks })
            .collect(),
        list,
        ..caret(block, 0, text)
    }
}

#[test]
fn bold_italic_and_underline_toggle_and_say_what_the_selection_has() {
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    // "Bold plain": the first word is bold and underlined.
    doc.located(formatted(
        0,
        "Bold plain",
        &[(4, marks::BOLD | marks::UNDERLINE), (10, 0)],
        None,
    ));
    // The toolbar follows the caret: the character before it decides.
    assert_eq!(doc.marks((2, 2)), marks::BOLD | marks::UNDERLINE);
    assert_eq!(doc.marks((4, 4)), marks::BOLD | marks::UNDERLINE);
    assert_eq!(doc.marks((5, 5)), 0);
    assert_eq!(doc.marks((0, 0)), marks::BOLD | marks::UNDERLINE);
    // A selection has what all of it has.
    assert_eq!(doc.marks((0, 4)), marks::BOLD | marks::UNDERLINE);
    assert_eq!(doc.marks((2, 7)), 0);

    // Bold over a bold selection takes it off, and says so.
    let step = doc.key(Key::Bold, (0, 4));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Format {
            block: 0,
            start: 0,
            end: 4,
            patch: FormatPatch {
                bold: Some(false),
                italic: None,
                underline: None,
            },
        })]
    );
    assert_eq!(
        step.notice,
        Some(Notice::Format {
            mark: marks::BOLD,
            on: false
        })
    );
    // The toolbar shows it at once, before the engine answers.
    assert_eq!(doc.marks((0, 4)), marks::UNDERLINE);
    // Over a selection only partly bold it puts bold on everywhere.
    let step = doc.key(Key::Bold, (2, 7));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Format {
            block: 0,
            start: 2,
            end: 7,
            patch: FormatPatch {
                bold: Some(true),
                italic: None,
                underline: None,
            },
        })]
    );
    assert_eq!(doc.marks((2, 7)), marks::BOLD);
    assert_eq!(doc.marks((0, 2)), marks::UNDERLINE);
    // Clear formatting is said too.
    let plain = FormatPatch {
        bold: Some(false),
        italic: Some(false),
        underline: Some(false),
    };
    assert_eq!(doc.format(plain, (0, 10)).notice, Some(Notice::Cleared));
    assert_eq!(doc.marks((0, 10)), 0);

    // Typed text takes the formatting of the character before it.
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(formatted(0, "ab", &[(1, marks::ITALIC), (2, 0)], None));
    doc.input("aXb", (2, 2));
    assert_eq!(doc.marks((1, 2)), marks::ITALIC);
    assert_eq!(doc.marks((2, 3)), 0);
}

#[test]
fn list_items_indent_with_tab_and_end_with_enter_or_backspace_as_in_word() {
    // "1.  Item": a marker the reader drew, then the text.
    let item = formatted(0, "1.  Item", &[(4, marks::MARKER), (8, 0)], Some(0));
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(item.clone());
    assert_eq!(doc.list(), Some(0));
    // The marker is not text: it never counts as formatted.
    assert_eq!(doc.marks((0, 8)), 0);

    // Tab goes one level deeper, Shift+Tab one back. Each is said.
    let step = doc.key(Key::Indent, (8, 8));
    assert!(step.handled);
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::List {
            block: 0,
            level: Some(1)
        })]
    );
    assert_eq!(step.notice, Some(Notice::List(Some(1))));
    settle(&mut doc, "1.  Item");
    doc.located(Caret {
        list: Some(1),
        ..item.clone()
    });
    let step = doc.key(Key::Outdent, (8, 8));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::List {
            block: 0,
            level: Some(0)
        })]
    );
    settle(&mut doc, "1.  Item");
    doc.located(item.clone());
    // At the first level Shift+Tab, like Tab outside a list, moves focus.
    assert_eq!(doc.key(Key::Outdent, (8, 8)), Step::default());

    // Enter in an item with text splits it, as anywhere.
    let step = doc.key(Key::Enter, (8, 8));
    assert!(matches!(
        edits(&step)[..],
        [Command::Doc(DocEdit::Split { .. })]
    ));
    // Backspace right after the marker takes the item out of its list, not into
    // the paragraph before.
    let mut doc = RichDocument::new();
    doc.place(point(3, 0));
    doc.located(formatted(
        3,
        "1.  Item",
        &[(4, marks::MARKER), (8, 0)],
        Some(0),
    ));
    let step = doc.key(Key::Backspace, (4, 4));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::List {
            block: 3,
            level: None
        })]
    );
    assert_eq!(step.notice, Some(Notice::List(None)));
    assert!(
        doc.surface().unwrap().read_only,
        "the marker goes: read again"
    );
    assert_eq!(doc.wanted(), Some(point(3, 0)));

    // Enter in an empty item ends the list there.
    let mut doc = RichDocument::new();
    doc.place(point(2, 0));
    doc.located(formatted(2, "2.  ", &[(4, marks::MARKER)], Some(0)));
    let step = doc.key(Key::Enter, (4, 4));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::List {
            block: 2,
            level: None
        })]
    );

    // Outside a list Tab is the page's, even while the paragraph is read again.
    let mut doc = placed(2, 1, 0, "plain");
    assert_eq!(doc.key(Key::Indent, (0, 0)), Step::default());
    doc.key(Key::Undo, (0, 0));
    assert_eq!(doc.key(Key::Indent, (0, 0)), Step::default());
}

#[test]
fn a_list_item_shows_its_new_number_after_tab_with_the_caret_where_it_was() {
    // "10.  Item", the caret inside "Item" after "It".
    let item = formatted(0, "10.  Item", &[(5, marks::MARKER), (9, 0)], Some(0));
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(item);
    let step = doc.key(Key::Indent, (7, 7));
    // The marker will read differently, so the paragraph is read again.
    assert!(step.render);
    assert!(doc.surface().unwrap().read_only);
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(0, 7)]);
    // The engine numbered it again: "1.  Item". The caret is put back after "It".
    let step = doc.located(Caret {
        list: Some(1),
        runs: vec![
            MarkRun {
                end: 4,
                marks: marks::MARKER,
            },
            MarkRun { end: 8, marks: 0 },
        ],
        ..caret(0, 7, "1.  Item")
    });
    assert_eq!(locates(&step), [point(0, 6)]);
    let step = doc.located(Caret {
        list: Some(1),
        ..caret(0, 6, "1.  Item")
    });
    assert!(step.render);
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.text.as_str(), surface.select),
        ("1.  Item", (6, 6))
    );
    assert!(!surface.read_only);
    assert_eq!(doc.list(), Some(1));
}

#[test]
fn shortcuts_follow_the_key_under_a_latin_layout_and_its_place_under_any_other() {
    // Arabic: Ctrl and the key marked B gives "لا", Z gives "ئ".
    assert_eq!(
        key_of("\u{644}\u{627}", "KeyB", true, false),
        Some(Key::Bold)
    );
    assert_eq!(key_of("\u{626}", "KeyZ", true, false), Some(Key::Undo));
    assert_eq!(key_of("\u{626}", "KeyZ", true, true), Some(Key::Redo));
    assert_eq!(key_of("\u{63A}", "KeyU", true, false), Some(Key::Underline));
    assert_eq!(key_of("\u{647}", "KeyI", true, false), Some(Key::Italic));
    // French: the key marked Z sits where QWERTY has W. It is still undo.
    assert_eq!(key_of("z", "KeyW", true, false), Some(Key::Undo));
    assert_eq!(key_of("w", "KeyZ", true, false), None);
    assert_eq!(key_of("B", "KeyB", true, false), Some(Key::Bold));
    // Without Ctrl a letter is text.
    assert_eq!(key_of("b", "KeyB", false, false), None);
    assert_eq!(key_of("Tab", "Tab", false, false), Some(Key::Indent));
    assert_eq!(key_of("Tab", "Tab", false, true), Some(Key::Outdent));
    assert_eq!(key_of("Enter", "Enter", false, true), Some(Key::Enter));
    // The shell's own shortcuts read keys the same way.
    assert_eq!(shortcut_key("\u{633}", "KeyS"), "S");
    assert_eq!(shortcut_key("s", "KeyD"), "s");
    assert_eq!(shortcut_key("/", "Slash"), "/");
    assert_eq!(shortcut_key("\u{661}", "Digit1"), "1");
}

#[test]
fn format_and_list_changes_are_said_in_the_readers_language() {
    let en = LocaleStrings::load(Locale::En);
    let ar = LocaleStrings::load(Locale::Ar);
    let bold_on = Notice::Format {
        mark: marks::BOLD,
        on: true,
    };
    assert_eq!(
        semantics::notice_text(bold_on, &en, Locale::En).as_deref(),
        Some("Bold on")
    );
    assert_eq!(
        semantics::notice_text(
            Notice::Format {
                mark: marks::ITALIC,
                on: false
            },
            &en,
            Locale::En
        )
        .as_deref(),
        Some("Italic off")
    );
    assert_eq!(
        semantics::notice_text(bold_on, &ar, Locale::Ar).as_deref(),
        Some(ar.rich_format_on.replace("{name}", &ar.rich_bold).as_str())
    );
    assert_eq!(
        semantics::notice_text(Notice::List(Some(1)), &en, Locale::En).as_deref(),
        Some("List level 2")
    );
    let level = semantics::notice_text(Notice::List(Some(1)), &ar, Locale::Ar).unwrap();
    assert!(level.ends_with('2'), "{level}");
    assert_eq!(
        semantics::notice_text(Notice::Cleared, &en, Locale::En).as_deref(),
        Some("Formatting cleared")
    );
    // Errors are shown and said by the shell, not here.
    assert_eq!(
        semantics::notice_text(Notice::Rejected, &en, Locale::En),
        None
    );
}

#[test]
fn a_change_put_into_the_plain_surface_types_over_only_what_changed() {
    assert_eq!(surface_change("abc", "abc"), None);
    assert_eq!(
        surface_change("hello world", "hello brave world"),
        Some((6, 6, "brave ".to_owned()))
    );
    // UTF-16 units, as a text field counts them, and whole clusters.
    assert_eq!(
        surface_change("\u{1F600}x", "\u{1F600}yx"),
        Some((2, 2, "y".to_owned()))
    );
    let (start, end, text) = surface_change(BASE, COMPOSED).unwrap();
    assert_eq!((start, end, text.as_str()), (2, 2, "\u{62A}"));
}

#[test]
fn only_a_focused_surface_takes_a_small_change_as_typing() {
    // Typing goes to whatever has focus, so another field never takes the text.
    assert_eq!(
        typed_surface_change("hello world", "hello brave world", true),
        Some((6, 6, "brave ".to_owned()))
    );
    assert_eq!(
        typed_surface_change("hello world", "hello brave world", false),
        None
    );
    // A large change is set, not typed.
    let large = "x".repeat(MAX_TYPED_SURFACE_CHANGE + 1);
    assert_eq!(typed_surface_change("", &large, true), None);
    assert_eq!(typed_surface_change(&large, "", true), None);
    let most = "x".repeat(MAX_TYPED_SURFACE_CHANGE);
    assert!(typed_surface_change("", &most, true).is_some());
}

#[test]
fn bold_switched_where_there_is_no_word_waits_for_the_text_typed_next() {
    let bold = FormatPatch {
        bold: Some(true),
        italic: None,
        underline: None,
    };
    let mut doc = RichDocument::new();
    doc.tick(10_000);
    doc.place(point(0, 0));
    doc.located(formatted(0, "one two", &[(7, 0)], None));
    // Between two words Ctrl+B changes nothing in the text. The button shows bold
    // pressed and the change is said.
    let step = doc.key(Key::Bold, (3, 3));
    assert!(step.handled && step.intents.is_empty());
    assert_eq!(
        step.notice,
        Some(Notice::Format {
            mark: marks::BOLD,
            on: true
        })
    );
    assert_eq!(doc.marks((3, 3)), marks::BOLD);
    // Somewhere else the toolbar is as the text is.
    assert_eq!(doc.marks((7, 7)), 0);
    // Italic on top keeps bold.
    doc.key(Key::Italic, (3, 3));
    assert_eq!(doc.marks((3, 3)), marks::BOLD | marks::ITALIC);
    doc.key(Key::Italic, (3, 3));
    assert_eq!(doc.marks((3, 3)), marks::BOLD);
    // What is typed there is bold, as one typing run.
    assert_eq!(
        edits(&doc.input("oneX two", (4, 4))),
        [typed_with(0, 3, "X", false, bold)]
    );
    assert_eq!(
        edits(&doc.input("oneXY two", (5, 5))),
        [typed_with(0, 4, "Y", true, bold)]
    );
    // It shows bold at once, before the engine answers.
    assert_eq!(doc.marks((3, 5)), marks::BOLD);
    assert_eq!(doc.marks((5, 5)), marks::BOLD);
    assert_eq!(doc.marks((6, 9)), 0);
    // A pause starts a new step, still bold.
    doc.tick(10_000 + RUN_PAUSE_MS + 1);
    assert_eq!(
        edits(&doc.input("oneXYZ two", (6, 6))),
        [typed_with(0, 5, "Z", false, bold)]
    );

    // Moving the caret forgets the switch, even back to the same place.
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(formatted(0, "one two", &[(7, 0)], None));
    doc.key(Key::Bold, (3, 3));
    doc.moved();
    assert_eq!(doc.marks((3, 3)), 0);
    assert_eq!(edits(&doc.input("oneX two", (4, 4))), [text(0, 3, 3, "X")]);
    // So does typing somewhere else, or any other key.
    doc.key(Key::Bold, (4, 4));
    assert_eq!(doc.marks((4, 4)), marks::BOLD);
    assert_eq!(edits(&doc.input("XoneX two", (1, 1))), [text(0, 0, 0, "X")]);
    assert_eq!(doc.marks((5, 5)), 0);
    doc.key(Key::Underline, (5, 5));
    assert_eq!(doc.marks((5, 5)), marks::UNDERLINE);
    doc.key(Key::Bold, (5, 5));
    assert_eq!(doc.marks((5, 5)), marks::UNDERLINE | marks::BOLD);
    doc.key(Key::Undo, (5, 5));
    assert_eq!(doc.marks((5, 5)), 0);

    // Switching off works the same way: after bold text, Ctrl+B makes the next
    // text plain.
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(formatted(0, "Bold ", &[(5, marks::BOLD)], None));
    let step = doc.key(Key::Bold, (5, 5));
    assert_eq!(
        step.notice,
        Some(Notice::Format {
            mark: marks::BOLD,
            on: false
        })
    );
    assert_eq!(doc.marks((5, 5)), 0);
    let plain = FormatPatch {
        bold: Some(false),
        italic: None,
        underline: None,
    };
    assert_eq!(
        edits(&doc.input("Bold p", (6, 6))),
        [typed_with(0, 5, "p", false, plain)]
    );
    assert_eq!(doc.marks((6, 6)), 0);

    // In an empty paragraph, and in an empty list item after its marker, too.
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    doc.located(formatted(0, "", &[], None));
    doc.key(Key::Bold, (0, 0));
    assert_eq!(doc.marks((0, 0)), marks::BOLD);
    assert_eq!(
        edits(&doc.input("a", (1, 1))),
        [typed_with(0, 0, "a", false, bold)]
    );
    assert_eq!(doc.marks((1, 1)), marks::BOLD);
    let mut doc = RichDocument::new();
    doc.place(point(0, 4));
    doc.located(formatted(0, "1.  ", &[(4, marks::MARKER)], Some(0)));
    doc.key(Key::Bold, (4, 4));
    assert_eq!(doc.marks((4, 4)), marks::BOLD);
    assert_eq!(
        edits(&doc.input("1.  a", (5, 5))),
        [typed_with(0, 4, "a", false, bold)]
    );
    // The marker stays the marker: the typed letter is text, and bold.
    assert_eq!(doc.marks((5, 5)), marks::BOLD);
    assert_eq!(doc.marks((4, 5)), marks::BOLD);
}

/// Backspace and Ctrl+Backspace delete what nobody selected, so a picture there stays. A
/// selection goes with all that is in it.
#[test]
fn a_deletion_says_whether_something_was_selected() {
    let erase = |start, end| {
        Command::Doc(DocEdit::Erase {
            block: 1,
            start,
            end,
        })
    };
    let mut doc = placed(3, 1, 8, "See the box");
    doc.before_input(true);
    assert_eq!(edits(&doc.input("See box", (4, 4))), [erase(4, 8)]);
    assert_eq!(doc.surface().unwrap().select, (4, 4));
    settle(&mut doc, "See box");
    // The same change with a selection, and one the browser announced nothing about.
    doc.before_input(false);
    assert_eq!(edits(&doc.input("box", (0, 0))), [text(1, 0, 4, "")]);
    settle(&mut doc, "box");
    // Text put in place of something is typing, whatever was announced.
    doc.before_input(true);
    assert_eq!(edits(&doc.input("fox", (1, 1))), [text(1, 0, 1, "f")]);
    settle(&mut doc, "fox");
    assert_eq!(edits(&doc.input("fo", (2, 2))), [text(1, 2, 3, "")]);
}

#[test]
fn a_document_that_is_only_read_and_a_refused_save_say_why() {
    for locale in [Locale::En, Locale::Ar] {
        let s = LocaleStrings::load(locale);
        let texts = [
            semantics::reading_text(None, &s),
            semantics::reading_text(Some(PatchStatus::Signed), &s),
            semantics::reading_text(Some(PatchStatus::Restricted), &s),
            semantics::refusal_text(WebErrorCode::UnsafeExport, &s),
            semantics::refusal_text(WebErrorCode::Limit, &s),
            semantics::refusal_text(WebErrorCode::BadFrame, &s),
        ];
        assert_eq!(texts[0], s.rich_mode_reading);
        assert_eq!(texts[5], s.save_failed);
        for (index, text) in texts.iter().enumerate() {
            assert!(!text.is_empty());
            assert!(!texts[..index].contains(text), "{text}");
        }
    }
}
