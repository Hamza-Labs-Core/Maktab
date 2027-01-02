//! S01-03 part 2, shell side: a document of the engine edited on its page.
//!
//! The state machine of the caret and its paragraph, the accessibility decisions and the session's handling
//! of a file the engine writes are all sans-I/O, so they are driven here directly.
//! Every fixture is synthetic.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::frame::{
    marks, Caret, CaretAsk, CaretView, CellAt, Command, DocEdit, FormatPatch, MarkRun, Motion,
    ParagraphFormat, ParagraphLook, Point, SpanChange, SpanEdit, TextEdit, Trail, Typed, Unit,
    MAX_PARAGRAPH_BYTES,
};
use maktab_protocol::web::patch::{Affinity, PatchStatus, Selection, TextPoint};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_web::commands::shortcut_key;
use maktab_web::commands::{is_command_enabled, CommandId};
use maktab_web::files::{LocalSource, SaveDestination, SaveOutcome};
use maktab_web::graphemes::{surface_change, typed_surface_change, MAX_TYPED_SURFACE_CHANGE};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::nosos::document::{
    key_of, motion_of, Intent, Key, Notice, Reach, RichDocument, Step, MAX_AHEAD, RUN_PAUSE_MS,
};
use maktab_web::nosos::fit::{most_scale, Fit};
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

/// The same place, with the caret drawn beside the letter before it: as after typing.
fn typed_at(block: u32, byte: u32) -> TextPoint {
    TextPoint {
        affinity: Affinity::Upstream,
        ..point(block, byte)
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

/// The answer of the engine with a caret and nothing selected.
fn view(caret: Caret) -> CaretView {
    CaretView {
        cell: None,
        anchor: caret.point,
        caret,
        trail: Trail::default(),
        marks: 0,
        rects: Vec::new(),
        look: None,
    }
}

/// The answer to the last question.
fn located(doc: &mut RichDocument, caret: Caret) -> Step {
    doc.viewed(doc.asked(), view(caret))
}

/// The engine has no answer to the last question.
fn locate_failed(doc: &mut RichDocument, code: WebErrorCode) -> Step {
    doc.failed(doc.asked(), code)
}

/// A document with the caret placed in one of its paragraphs.
fn placed(_blocks: u32, block: u32, byte: u32, text: &str) -> RichDocument {
    let mut doc = RichDocument::new();
    let step = doc.place(point(block, byte));
    let at = point(block, byte);
    assert_eq!(
        step.intents,
        [Intent::Ask(CaretAsk::Show(Selection {
            anchor: at,
            focus: at
        }))]
    );
    assert!(
        doc.surface().is_none(),
        "nothing is shown before the engine answers"
    );
    let step = located(&mut doc, caret(block, byte, text));
    assert!(step.render && step.intents.is_empty());
    doc
}

/// The edits, without what was selected when they were made.
fn edits(step: &Step) -> Vec<Command> {
    let bare = |command| match command {
        Command::Over(_, command) => *command,
        other => other,
    };
    sent(step).into_iter().map(bare).collect()
}

/// The edits as they are sent.
fn sent(step: &Step) -> Vec<Command> {
    step.intents
        .iter()
        .filter_map(|intent| match intent {
            Intent::Edit(command) => Some(command.clone()),
            Intent::Ask(_) => None,
        })
        .collect()
}

fn asks(step: &Step) -> Vec<CaretAsk> {
    step.intents
        .iter()
        .filter_map(|intent| match intent {
            Intent::Ask(ask) => Some(ask.clone()),
            Intent::Edit(_) => None,
        })
        .collect()
}

/// Where the caret is asked for.
fn locates(step: &Step) -> Vec<TextPoint> {
    asks(step)
        .into_iter()
        .map(|ask| match ask {
            CaretAsk::Show(selection) => selection.focus,
            // After undo and redo the engine says where the edit was.
            CaretAsk::Changed(point) => point,
            other => panic!("not a caret: {other:?}"),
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

/// Text deleted that nobody selected.
fn erase(block: u32, start: u32, end: u32) -> Command {
    Command::Doc(DocEdit::Erase { block, start, end })
}

/// Acknowledge everything and answer the caret request that follows.
fn settle(doc: &mut RichDocument, paragraph: &str) {
    let step = doc.advanced(true);
    let wanted = locates(&step);
    assert_eq!(wanted.len(), 1, "one caret request per acknowledgement");
    let at = wanted[0];
    let byte = at.byte.min(paragraph.len() as u32);
    let step = located(doc, caret(at.block, byte, paragraph));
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
    assert_eq!(located(&mut doc, caret(0, 3, "abc")), Step::default());
    assert_eq!(doc.surface().unwrap().text, "abcd");
    // Still on their way: nothing is asked yet.
    assert_eq!(doc.advanced(false), Step::default());
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [typed_at(0, 4)]);
    let step = located(&mut doc, caret(0, 4, "abcd"));
    assert!(step.render);
    assert_eq!(doc.surface().unwrap().select, (4, 4));
    assert!(!doc.is_busy());

    // A deletion of a letter with its marks removes the whole cluster as one edit. Nothing
    // was selected, so it is one that leaves a picture there.
    let mut doc = placed(1, 0, 18, ARABIC);
    let shorter = format!("{}{}", &ARABIC[..14], &ARABIC[18..]);
    let step = doc.input(&shorter, (7, 7));
    assert_eq!(edits(&step), [erase(0, 14, 18)]);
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
        for key in [
            Key::Enter,
            Key::Backspace,
            Key::Bold,
            Key::Undo,
            Key::Delete,
        ] {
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
    assert_eq!(located(&mut doc, caret(1, 0, "other")), Step::default());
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

    // Enter over a selection puts the paragraph end in its place, as one step to undo.
    let mut doc = placed(3, 0, 0, "one two three");
    let step = doc.key(Key::Enter, (3, 7));
    assert_eq!(edits(&step), [span((0, 3), (0, 7), "\n")]);
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(1, 0)]);
    located(&mut doc, caret(1, 0, " three"));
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
    // As dictation may do it all the same. It is not lost, and takes its turn.
    assert!(doc.input("x tail", (1, 1)).intents.is_empty());
    let step = doc.advanced(true);
    let asked = locates(&step);
    assert_eq!((asked[0].block, asked[0].byte), (1, u32::MAX));
    // The engine answers with the end of the joined paragraph. The caret belongs
    // where the two met, so it is asked for once more.
    let step = located(&mut doc, caret(1, 11, "Second tail"));
    assert_eq!(locates(&step), [point(1, 6)]);
    let step = located(&mut doc, caret(1, 6, "Second tail"));
    assert!(step.render);
    assert_eq!(edits(&step), [text(1, 6, 6, "x")]);
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.block, surface.select, surface.read_only),
        (1, (7, 7), false)
    );

    // The first paragraph has nothing before it.
    let mut doc = placed(3, 0, 0, "first");
    assert_eq!(doc.key(Key::Backspace, (0, 0)), Step::default());
}

fn span(from: (u32, u32), to: (u32, u32), text: &str) -> Command {
    Command::Span(SpanEdit {
        from,
        to,
        change: SpanChange::Replace(text.to_owned()),
    })
}

/// The engine says that this is selected, with `paragraph` the one the selection ends in.
fn chosen(anchor: TextPoint, end: Caret, marks: u8) -> CaretView {
    CaretView {
        anchor,
        marks,
        rects: vec![[100, 96, 40, 19], [96, 116, 60, 19]],
        ..view(end)
    }
}

/// A document in which the second half of block 1 up to byte 3 of block 3 is selected.
fn across() -> RichDocument {
    let mut doc = placed(5, 1, 4, "Second");
    doc.select_all((4, 4));
    let answer = chosen(point(1, 4), caret(3, 3, "Fourth"), 0);
    assert!(doc.viewed(doc.asked(), answer).render);
    doc
}

#[test]
fn an_arrow_is_the_engines_to_follow_and_what_is_typed_meanwhile_goes_there() {
    let mut doc = placed(4, 1, 3, "middle");
    let step = doc.go(Motion::Down, false, (3, 3));
    assert!(step.handled);
    let at = Selection {
        anchor: point(1, 3),
        focus: point(1, 3),
    };
    assert_eq!(
        asks(&step),
        [CaretAsk::Move {
            selection: at,
            motion: Motion::Down,
            extend: false,
            trail: Trail::default(),
            page: 0
        }]
    );
    // Typed before the answer: the input element is not asked to take it, and it waits.
    assert!(doc.is_busy() && !doc.takes_text());
    assert!(doc.text("x", (3, 3)).intents.is_empty());
    assert!(doc.go(Motion::Right, false, (3, 3)).intents.is_empty());
    assert!(doc.text("y", (3, 3)).intents.is_empty());
    let trail = Trail {
        column: Some(120),
        left_down: None,
    };
    let answer = CaretView {
        trail,
        ..view(caret(2, 1, "below"))
    };
    // "x" goes in where the arrow went. The next arrow waits until the engine has it.
    let step = doc.viewed(doc.asked(), answer);
    assert_eq!(edits(&step), [text(2, 1, 1, "x")]);
    assert!(asks(&step).is_empty());
    let step = doc.advanced(true);
    assert!(matches!(
        asks(&step)[..],
        [CaretAsk::Move {
            motion: Motion::Right,
            ..
        }]
    ));
    let step = located(&mut doc, caret(2, 3, "bxelow"));
    assert_eq!(edits(&step), [text(2, 3, 3, "y")]);
    settle(&mut doc, "bxeylow");
    assert_eq!(doc.surface().unwrap().select, (4, 4));
    assert!(!doc.is_busy());

    // The column goes from one arrow to the next, and typing ends it.
    let mut doc = placed(4, 1, 3, "middle");
    doc.go(Motion::Down, false, (3, 3));
    let answer = CaretView {
        trail,
        ..view(caret(2, 1, "below"))
    };
    doc.viewed(doc.asked(), answer);
    let kept = |step: &Step| match &asks(step)[..] {
        [CaretAsk::Move { trail, .. }] => *trail,
        other => panic!("not a move: {other:?}"),
    };
    assert_eq!(kept(&doc.go(Motion::Down, false, (1, 1))), trail);
    located(&mut doc, caret(3, 1, "end"));
    doc.input("eXnd", (2, 2));
    settle(&mut doc, "eXnd");
    assert_eq!(kept(&doc.go(Motion::Up, false, (2, 2))), Trail::default());

    // Nowhere to go: the caret stays, and the text can be typed in again.
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    assert!(step.intents.is_empty() && step.notice.is_none());
    assert_eq!(doc.surface().unwrap().block, 3);
    assert!(!doc.surface().unwrap().read_only && doc.takes_text());

    // A paragraph too long to edit in place says so.
    let mut doc = placed(4, 1, 0, "middle");
    doc.go(Motion::Down, false, (0, 0));
    let step = locate_failed(&mut doc, WebErrorCode::Limit);
    assert_eq!(step.notice, Some(Notice::TooLong));
    assert_eq!(doc.surface().unwrap().block, 1);
}

#[test]
fn keys_move_as_each_system_does_it() {
    let pc = |key, command| motion_of(key, command, false, false);
    assert_eq!(pc("ArrowLeft", false), Some(Motion::Left));
    assert_eq!(pc("ArrowLeft", true), Some(Motion::WordLeft));
    assert_eq!(pc("ArrowDown", false), Some(Motion::Down));
    assert_eq!(pc("Home", false), Some(Motion::LineStart));
    assert_eq!(pc("Home", true), Some(Motion::Start));
    assert_eq!(pc("End", true), Some(Motion::End));
    assert_eq!(pc("PageDown", false), Some(Motion::PageDown));
    assert_eq!(pc("a", true), None);
    // A Mac goes by words with Option and to the ends with Command.
    let mac = |key, command, option| motion_of(key, command, option, true);
    assert_eq!(mac("ArrowRight", false, true), Some(Motion::WordRight));
    assert_eq!(mac("ArrowRight", true, false), Some(Motion::LineRight));
    assert_eq!(mac("ArrowUp", true, false), Some(Motion::Start));
}

#[test]
fn a_press_starts_a_selection_and_a_drag_grows_it_from_there() {
    let at = |x| Point { x, y: 100 };
    let mut doc = placed(3, 0, 0, "one two three");
    let step = doc.press(at(40), Unit::Word, Reach::New, (0, 0));
    assert_eq!(
        asks(&step),
        [CaretAsk::Hit {
            point: at(40),
            unit: Unit::Word,
            base: None
        }]
    );
    // The pointer is faster than the engine: only its last place counts.
    for x in [50, 60, 70] {
        let step = doc.press(at(x), Unit::Word, Reach::Drag, (0, 0));
        assert!(step.handled && step.intents.is_empty());
    }
    let word = chosen(point(0, 4), caret(0, 7, "one two three"), 0);
    let step = doc.viewed(doc.asked(), word);
    let base = Selection {
        anchor: point(0, 4),
        focus: point(0, 7),
    };
    assert_eq!(
        asks(&step),
        [CaretAsk::Hit {
            point: at(70),
            unit: Unit::Word,
            base: Some(base)
        }]
    );
    assert_eq!(doc.surface().unwrap().select, (4, 7));
    // Back over the word it began with, the word stays selected: the same base.
    let grown = chosen(point(0, 4), caret(0, 13, "one two three"), 0);
    doc.viewed(doc.asked(), grown);
    let step = doc.press(at(10), Unit::Word, Reach::Drag, (4, 13));
    assert!(matches!(asks(&step)[..], [CaretAsk::Hit { base: Some(b), .. }] if b == base));
    let back = chosen(point(0, 7), caret(0, 0, "one two three"), 0);
    doc.viewed(doc.asked(), back);
    let surface = doc.surface().unwrap();
    assert_eq!((surface.select, surface.backward), ((0, 7), true));
    assert_eq!(doc.rects().len(), 2);
    assert!(doc.is_wide() && doc.wide().is_none());

    // Shift and a press move the end of the selection there is.
    let step = doc.press(at(90), Unit::Letter, Reach::Extend, (0, 7));
    let held = Selection {
        anchor: point(0, 7),
        focus: point(0, 7),
    };
    assert!(matches!(asks(&step)[..], [CaretAsk::Hit { base: Some(b), .. }] if b == held));

    // The browser's own way to select, such as of a screen reader, counts too.
    let mut doc = placed(3, 0, 0, "one two three");
    let step = doc.selected((4, 7));
    assert_eq!(asks(&step), [CaretAsk::Show(base)]);
    assert_eq!(doc.selected((4, 7)), Step::default());
}

#[test]
fn everything_acts_on_a_selection_over_several_paragraphs_as_one_step() {
    let (from, to) = ((1, 4), (3, 3));
    // The input element has the part in the paragraph the selection ends in.
    let doc = across();
    assert_eq!(
        doc.wide(),
        Some(Selection {
            anchor: point(1, 4),
            focus: point(3, 3)
        })
    );
    assert_eq!(doc.surface().unwrap().select, (0, 3));
    assert!(!doc.takes_text());

    for (step, text) in [
        (across().text("x", (0, 3)), "x"),
        (across().text("a\r\nb", (0, 3)), "a\nb"),
        (across().key(Key::Enter, (0, 3)), "\n"),
        (across().key(Key::Backspace, (0, 3)), ""),
        (across().key(Key::Delete, (0, 3)), ""),
        (across().erase(true, (0, 3)), ""),
    ] {
        assert!(step.handled);
        assert_eq!(edits(&step), [span(from, to, text)], "{text:?}");
    }
    // The text is read again, and the caret is behind what was typed.
    let mut doc = across();
    doc.text("x", (0, 3));
    assert!(doc.surface().unwrap().read_only && doc.rects().is_empty());
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [typed_at(1, 5)]);
    located(&mut doc, caret(1, 5, "Secoxrth"));
    assert_eq!(doc.surface().unwrap().select, (5, 5));

    // Bold goes over all of it, and off again once all of it is bold.
    let mut doc = across();
    let format = |on| {
        Command::Span(SpanEdit {
            from,
            to,
            change: SpanChange::Format(FormatPatch {
                bold: Some(on),
                ..FormatPatch::default()
            }),
        })
    };
    let step = doc.key(Key::Bold, (0, 3));
    assert_eq!(edits(&step), [format(true)]);
    assert_eq!(doc.marks((0, 3)), marks::BOLD);
    doc.advanced(true);
    let bold = chosen(point(1, 4), caret(3, 3, "Fourth"), marks::BOLD);
    doc.viewed(doc.asked(), bold);
    assert_eq!(edits(&doc.key(Key::Bold, (0, 3))), [format(false)]);
    let step = across().key(Key::Clear, (0, 3));
    assert_eq!(
        edits(&step),
        [Command::Span(SpanEdit {
            from,
            to,
            change: SpanChange::Clear
        })]
    );

    // A whole table is not typed over: that is said, and the text is read again.
    let mut doc = across();
    doc.text("x", (0, 3));
    let step = doc.rejected(WebErrorCode::Unsupported, &[span((1, 4), (3, 3), "x")]);
    assert_eq!(step.notice, Some(Notice::OverTable));
    assert_eq!(asks(&step).len(), 1);
}

#[test]
fn letters_typed_over_a_selection_are_all_kept_in_their_order() {
    let mut doc = across();
    // Faster than the engine: the first replaces, the others follow it.
    assert_eq!(edits(&doc.text("a", (0, 3))).len(), 1);
    for letter in ["b", "c"] {
        assert!(doc.text(letter, (0, 3)).intents.is_empty());
    }
    doc.advanced(true);
    let step = located(&mut doc, caret(1, 5, "Secoarth"));
    let sent = edits(&step);
    // They waited together, so they go together, and are one step to undo with the letter that
    // replaced the selection.
    assert_eq!(sent, [typed(1, 5, "bc")]);
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.text.as_str(), surface.select),
        ("Secoabcrth", (7, 7))
    );
    // The word goes on in that step.
    assert_eq!(edits(&doc.text("d", (7, 7))), [typed(1, 7, "d")]);
}

#[test]
fn delete_at_the_end_joins_the_next_paragraph_and_words_are_taken_whole() {
    let mut doc = placed(3, 1, 5, "First");
    let step = doc.key(Key::Delete, (5, 5));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::MergePrevious { block: 2 })]
    );
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(1, 5)]);
    // Inside the text Delete is the browser's, and at the very end it does nothing.
    let mut doc = placed(3, 1, 2, "First");
    assert_eq!(doc.key(Key::Delete, (2, 2)), Step::default());
    let mut doc = placed(3, BLOCKS - 1, 4, "last");
    let step = doc.key(Key::Delete, (4, 4));
    assert!(step.handled && step.intents.is_empty());

    // Ctrl and Backspace: the engine says how far the word goes, then it is taken away.
    let mut doc = placed(3, 1, 7, "one two");
    let step = doc.erase(true, (7, 7));
    assert!(matches!(
        asks(&step)[..],
        [CaretAsk::Move {
            motion: Motion::WordBack,
            extend: true,
            ..
        }]
    ));
    let word = chosen(point(1, 7), caret(1, 4, "one two"), 0);
    let step = doc.viewed(doc.asked(), word);
    // Nobody selected the word, so a picture that stands in it stays.
    assert_eq!(edits(&step), [erase(1, 4, 7)]);
    assert_eq!(doc.surface().unwrap().text, "one ");
    // With something selected it goes as a selection does.
    let mut doc = placed(3, 1, 7, "one two");
    assert_eq!(edits(&doc.erase(true, (4, 7))), [text(1, 4, 7, "")]);
    // At the ends of a paragraph there is no word on that side: it joins the one beside it.
    let mut doc = placed(3, 1, 0, "one two");
    let join = |block| Command::Doc(DocEdit::MergePrevious { block });
    assert_eq!(edits(&doc.erase(true, (0, 0))), [join(1)]);
    let mut doc = placed(3, 1, 7, "one two");
    assert_eq!(edits(&doc.erase(false, (7, 7))), [join(2)]);
}

#[test]
fn a_cell_is_edited_in_its_table_and_tab_goes_from_cell_to_cell() {
    let cell = CellAt {
        block: 2,
        row: 0,
        col: 1,
    };
    let inside = |at: CellAt, caret: Caret| CaretView {
        cell: Some(at),
        ..view(caret)
    };
    let mut doc = placed(4, 0, 0, "before");
    doc.press(Point { x: 300, y: 200 }, Unit::Letter, Reach::New, (0, 0));
    doc.viewed(doc.asked(), inside(cell, caret(0, 2, "B1")));
    assert_eq!(doc.cell(), Some(cell));
    assert_eq!(doc.surface().unwrap().cell, Some(cell));
    let step = doc.input("B1x", (3, 3));
    assert_eq!(
        edits(&step),
        [Command::Within(cell, Box::new(text(0, 2, 2, "x")))]
    );
    doc.advanced(true);
    doc.viewed(doc.asked(), inside(cell, caret(0, 3, "B1x")));
    // Undo is of the whole document.
    let step = doc.key(Key::Undo, (3, 3));
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Undo)]);
    doc.advanced(true);
    doc.viewed(doc.asked(), inside(cell, caret(0, 2, "B1")));

    // Tab, and what is typed after it before the engine answers.
    let step = doc.key(Key::Indent, (2, 2));
    assert!(step.handled);
    assert!(matches!(
        asks(&step)[..],
        [CaretAsk::Move {
            motion: Motion::NextCell,
            ..
        }]
    ));
    doc.text("y", (2, 2));
    let below = CellAt {
        row: 1,
        col: 0,
        ..cell
    };
    // The same cell comes back: it was the last one, so the table gets a row.
    let step = doc.viewed(doc.asked(), inside(cell, caret(0, 2, "B1")));
    assert_eq!(edits(&step), [Command::Doc(DocEdit::AddRow { block: 2 })]);
    doc.advanced(true);
    let step = doc.viewed(doc.asked(), inside(cell, caret(0, 2, "B1")));
    assert!(matches!(
        asks(&step)[..],
        [CaretAsk::Move {
            motion: Motion::NextCell,
            ..
        }]
    ));
    let step = doc.viewed(doc.asked(), inside(below, caret(0, 0, "")));
    assert_eq!(
        edits(&step),
        [Command::Within(below, Box::new(text(0, 0, 0, "y")))]
    );
    let step = doc.key(Key::Outdent, (1, 1));
    assert!(step.handled);
}

#[test]
fn the_page_shows_a_word_while_it_is_composed_and_loses_it_when_it_is_given_up() {
    let mut doc = placed(2, 1, 4, BASE);
    doc.composition_start();
    doc.input(COMPOSED, (3, 3));
    let step = doc.compose(COMPOSED, 3);
    let at = point(1, 4);
    assert_eq!(
        asks(&step),
        [CaretAsk::Compose {
            selection: Selection {
                anchor: at,
                focus: at
            },
            text: "\u{62A}".to_owned(),
            caret: 2
        }]
    );
    assert!(edits(&step).is_empty());
    // The answer says where the caret is drawn. The input element keeps the word.
    let mut shown = view(caret(1, 6, COMPOSED));
    shown.caret.caret = [140, 116, 1, 19];
    assert_eq!(doc.viewed(doc.asked(), shown), Step::default());
    assert_eq!(doc.caret(), Some([140, 116, 1, 19]));
    // Given up: the page is drawn without it, and nothing is sent.
    let step = doc.composition_end(BASE, (2, 2));
    assert!(edits(&step).is_empty());
    assert_eq!(locates(&step), [at]);

    // Over a selection of several paragraphs it takes the place of all of it.
    let mut doc = across();
    doc.composition_start();
    let step = doc.compose("\u{62A}rth", 1);
    assert!(matches!(
        &asks(&step)[..],
        [CaretAsk::Compose { selection, text, .. }]
            if selection.anchor == point(1, 4) && text == "\u{62A}"
    ));
    let step = doc.composition_end("\u{62A}rth", (1, 1));
    assert_eq!(edits(&step), [span((1, 4), (3, 3), "\u{62A}")]);

    // It began before the engine said where the caret is: it goes in there.
    let mut doc = placed(4, 1, 3, "middle");
    doc.go(Motion::Down, false, (3, 3));
    doc.composition_start();
    assert_eq!(located(&mut doc, caret(2, 0, "below")), Step::default());
    let step = doc.composition_end("mid\u{62A}dle", (4, 4));
    assert!(edits(&step).is_empty());
    let step = located(&mut doc, caret(2, 0, "below"));
    assert_eq!(edits(&step), [text(2, 0, 0, "\u{62A}")]);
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
    // Clear formatting takes everything off what is selected.
    assert_eq!(
        edits(&doc.key(Key::Clear, (10, 13))),
        [Command::Span(SpanEdit {
            from: (0, 19),
            to: (0, 22),
            change: SpanChange::Clear
        })]
    );
}

#[test]
fn undo_and_redo_read_the_paragraph_again_and_a_refusal_restores_it() {
    let mut doc = placed(2, 1, 3, "abc");
    let step = doc.key(Key::Undo, (3, 3));
    assert!(step.handled && step.render);
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Undo)]);
    assert!(doc.surface().unwrap().read_only);
    // Typed while the document is unknown: not sent yet, and the surface is restored.
    let step = doc.input("abcX", (4, 4));
    assert!(step.intents.is_empty() && step.render);
    assert_eq!(doc.surface().unwrap().text, "abc");
    // The caret goes to the edit that was taken back, which only the engine knows.
    let step = doc.advanced(true);
    assert_eq!(asks(&step), [CaretAsk::Changed(point(1, 3))]);
    let step = located(&mut doc, caret(1, 2, "ab"));
    assert_eq!(edits(&step), [text(1, 2, 2, "X")]);
    let surface = doc.surface().unwrap();
    assert_eq!(
        (surface.text.as_str(), surface.select, surface.read_only),
        ("abX", (3, 3), false)
    );
    settle(&mut doc, "abX");
    let mut doc = placed(2, 1, 2, "ab");

    let step = doc.key(Key::Redo, (2, 2));
    assert_eq!(edits(&step), [Command::Doc(DocEdit::Redo)]);
    // Nothing to redo: the engine refuses, nothing is announced, the text is read again.
    let step = doc.rejected(WebErrorCode::Conflict, &[Command::Doc(DocEdit::Redo)]);
    assert_eq!(step.notice, None);
    assert_eq!(locates(&step), [point(1, 2)]);
    located(&mut doc, caret(1, 2, "ab"));
    assert!(!doc.is_busy());

    // Undo took the paragraph away: the nearest one before it is found.
    let mut doc = placed(3, 2, 0, "third");
    doc.undo();
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(2, 0)]);
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    let asked = locates(&step);
    assert_eq!((asked[0].block, asked[0].byte), (1, u32::MAX));
    located(&mut doc, caret(1, 6, "second"));
    assert_eq!(doc.surface().unwrap().block, 1);

    // A refused edit is announced, and what the surface assumed is thrown away.
    let mut doc = placed(2, 0, 3, "abc");
    let lost = edits(&doc.input("abcd", (4, 4)));
    let step = doc.rejected(WebErrorCode::Limit, &lost);
    assert_eq!(step.notice, Some(Notice::Rejected));
    assert_eq!(locates(&step), [typed_at(0, 3)]);
    located(&mut doc, caret(0, 3, "abc"));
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
    assert_eq!(located(&mut doc, caret(1, 0, "stale")), Step::default());
    assert!(doc.place(point(0, 0)).intents.is_empty());
    assert!(doc.advanced(true).intents.is_empty());
    let step = doc.resume();
    assert_eq!(locates(&step), [point(0, 0)]);
    located(&mut doc, caret(0, 0, "first"));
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
    located(&mut doc, caret(0, 4, BASE));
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
    assert_eq!(locates(&step), [typed_at(0, 4)]);
    located(&mut doc, caret(0, 3, "abc"));
    assert_eq!(doc.surface().unwrap().text, "abc");
    assert!(!doc.is_busy());
}

#[test]
fn focus_without_a_pointer_starts_at_the_first_paragraph_that_holds_a_caret() {
    let mut doc = RichDocument::new();
    let step = doc.enter();
    assert_eq!(locates(&step), [point(0, 0)]);
    // The document opens with a table.
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    assert_eq!(locates(&step), [point(1, 0)]);
    located(&mut doc, caret(1, 0, "text"));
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
    located(&mut doc, caret(0, 0, "text"));
    assert!(!doc.is_busy());
}

#[test]
fn the_overlay_is_the_only_textbox_and_sits_at_the_caret() {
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
    // Scrolled by 100: the caret at 116 is 16 below the top.
    assert_eq!(
        semantics::overlay_style(surface.caret, 100, None),
        "left:100px;top:16px;height:19px"
    );
    // Scrolled out of view the caret goes along. The input element stays inside the view,
    // so that no browser scrolls to it.
    assert_eq!(
        semantics::overlay_style(surface.caret, 300, None),
        "left:100px;top:-184px;height:19px"
    );
    assert_eq!(
        semantics::overlay_style(surface.caret, 300, Some(560)),
        "left:100px;top:0px;height:19px"
    );
    assert_eq!(
        semantics::overlay_style([100, 900, 1, 19], 0, Some(560)),
        "left:100px;top:541px;height:19px"
    );
    assert_eq!(
        semantics::selection_path(&[[1, 2, 3, 4], [5, -6, 7, 8]]),
        "M1 2h3v4h-3zM5 -6h7v8h-7z"
    );
    // Around the view as much again is asked for, so that scrolling a little shows it.
    assert_eq!(semantics::band(1000, 600), [400, 2200]);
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
    let cell = CellAt {
        block: 4,
        row: 1,
        col: 2,
    };
    assert_eq!(
        semantics::cell_label(&en.rich_cell_label, Locale::En, cell, 0, 1),
        "Table row 2, column 3, paragraph 1 of 1"
    );
    let label = semantics::cell_label(&ar.rich_cell_label, Locale::Ar, cell, 0, 1);
    assert!(!label.contains(['{', '}']), "{label}");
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
    // The engine has as many edits as it takes: the next one waits for an answer, and is sent
    // then.
    assert!(edits(&doc.input("ab cdef", (0, 0))).is_empty());
    assert_eq!(edits(&doc.advanced(false)), [erase(0, 0, 1)]);
    assert_eq!(doc.surface().unwrap().text, "ab cdef");
    for _ in 1..MAX_AHEAD {
        doc.advanced(false);
    }
    // A deletion, or a paste of several characters, is a step of its own and ends it.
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
    located(
        &mut doc,
        formatted(
            0,
            "Bold plain",
            &[(4, marks::BOLD | marks::UNDERLINE), (10, 0)],
            None,
        ),
    );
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
    assert_eq!(doc.key(Key::Clear, (0, 10)).notice, Some(Notice::Cleared));
    assert_eq!(doc.marks((0, 10)), 0);

    // Typed text takes the formatting of the character before it.
    let mut doc = RichDocument::new();
    doc.place(point(0, 0));
    located(
        &mut doc,
        formatted(0, "ab", &[(1, marks::ITALIC), (2, 0)], None),
    );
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
    located(&mut doc, item.clone());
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
    located(
        &mut doc,
        Caret {
            list: Some(1),
            ..item.clone()
        },
    );
    let step = doc.key(Key::Outdent, (8, 8));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::List {
            block: 0,
            level: Some(0)
        })]
    );
    settle(&mut doc, "1.  Item");
    located(&mut doc, item.clone());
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
    located(
        &mut doc,
        formatted(3, "1.  Item", &[(4, marks::MARKER), (8, 0)], Some(0)),
    );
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
    located(
        &mut doc,
        formatted(2, "2.  ", &[(4, marks::MARKER)], Some(0)),
    );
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
    located(&mut doc, item);
    let step = doc.key(Key::Indent, (7, 7));
    // The marker will read differently, so the paragraph is read again.
    assert!(step.render);
    assert!(doc.surface().unwrap().read_only);
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [point(0, 7)]);
    // The engine numbered it again: "1.  Item". The caret is put back after "It".
    let step = located(
        &mut doc,
        Caret {
            list: Some(1),
            runs: vec![
                MarkRun {
                    end: 4,
                    marks: marks::MARKER,
                },
                MarkRun { end: 8, marks: 0 },
            ],
            ..caret(0, 7, "1.  Item")
        },
    );
    assert_eq!(locates(&step), [point(0, 6)]);
    let step = located(
        &mut doc,
        Caret {
            list: Some(1),
            ..caret(0, 6, "1.  Item")
        },
    );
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
    located(&mut doc, formatted(0, "one two", &[(7, 0)], None));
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
    located(&mut doc, formatted(0, "one two", &[(7, 0)], None));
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
    located(&mut doc, formatted(0, "Bold ", &[(5, marks::BOLD)], None));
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
    located(&mut doc, formatted(0, "", &[], None));
    doc.key(Key::Bold, (0, 0));
    assert_eq!(doc.marks((0, 0)), marks::BOLD);
    assert_eq!(
        edits(&doc.input("a", (1, 1))),
        [typed_with(0, 0, "a", false, bold)]
    );
    assert_eq!(doc.marks((1, 1)), marks::BOLD);
    let mut doc = RichDocument::new();
    doc.place(point(0, 4));
    located(
        &mut doc,
        formatted(0, "1.  ", &[(4, marks::MARKER)], Some(0)),
    );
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
    let mut doc = placed(3, 1, 8, "See the box");
    doc.before_input(true);
    assert_eq!(edits(&doc.input("See box", (4, 4))), [erase(1, 4, 8)]);
    assert_eq!(doc.surface().unwrap().select, (4, 4));
    settle(&mut doc, "See box");
    // The same change with a selection.
    doc.before_input(false);
    assert_eq!(edits(&doc.input("box", (0, 0))), [text(1, 0, 4, "")]);
    settle(&mut doc, "box");
    // Text put in place of something is typing, whatever was announced.
    doc.before_input(true);
    assert_eq!(edits(&doc.input("fox", (1, 1))), [text(1, 0, 1, "f")]);
    settle(&mut doc, "fox");
    // One the browser announced nothing about: the last selection says it.
    assert_eq!(edits(&doc.input("fo", (2, 2))), [erase(1, 2, 3)]);
    let mut doc = placed(3, 1, 0, "See the box");
    doc.selected((4, 8));
    assert_eq!(edits(&doc.input("See box", (4, 4))), [text(1, 4, 8, "")]);
}

/// Some keyboards of phones tell of no deletion. They compose the word at the caret again,
/// with a letter less, or with nothing left of it.
#[test]
fn a_deletion_that_comes_as_a_composition_is_one_too() {
    for (word, left, end) in [
        ("box", "bo", 2),
        ("box", "", 0),
        ("\u{628}\u{64A}\u{62A}", "\u{628}\u{64A}", 4),
        ("\u{628}\u{64A}\u{62A}", "", 0),
    ] {
        let whole = format!("1 {word}");
        let units = |text: &str| text.encode_utf16().count() as u32;
        let mut doc = placed(3, 1, whole.len() as u32, &whole);
        doc.composition_start();
        let value = format!("1 {left}");
        let at = (units(&value), units(&value));
        let mut sent = edits(&doc.input(&value, at));
        sent.extend(edits(&doc.composition_end(&value, at)));
        assert_eq!(sent, [erase(1, 2 + end, whole.len() as u32)], "{word}");
        assert_eq!(doc.surface().unwrap().text, value);
        // Composed over a selection and given up, what was selected is gone as selected.
        let mut doc = placed(3, 1, 0, &whole);
        doc.selected((2, units(&whole)));
        doc.composition_start();
        let mut sent = edits(&doc.input("1 ", (2, 2)));
        sent.extend(edits(&doc.composition_end("1 ", (2, 2))));
        assert_eq!(sent, [text(1, 2, whole.len() as u32, "")], "{word}");
    }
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

/// The caret is taken to an edit in another paragraph, and what is typed next goes there.
#[test]
fn after_undo_the_next_letter_goes_in_where_the_edit_was() {
    let mut doc = placed(4, 3, 5, "below");
    doc.key(Key::Undo, (5, 5));
    // Typed at once: it waits until it is known where.
    let step = doc.text("x", (5, 5));
    assert!(step.handled && step.intents.is_empty());
    assert_eq!(asks(&doc.advanced(true)), [CaretAsk::Changed(point(3, 5))]);
    let step = located(&mut doc, caret(1, 2, "ab"));
    assert_eq!(edits(&step), [text(1, 2, 2, "x")]);
    // Only once: the next question is about the caret again.
    doc.advanced(true);
    located(&mut doc, caret(1, 3, "abx"));
    doc.key(Key::Redo, (3, 3));
    // A lost worker is asked for the caret as it was.
    doc.suspend();
    let asked = asks(&doc.resume());
    let [CaretAsk::Show(selection)] = asked.as_slice() else {
        panic!("{asked:?}");
    };
    assert_eq!((selection.focus.block, selection.focus.byte), (1, 3));
}

/// However far the typing is ahead of the engine, no letter is refused, lost or moved.
#[test]
fn typing_far_ahead_of_the_engine_keeps_every_letter_in_its_place() {
    for letters in [
        "The quick brown fox jumps. ",
        "\u{643}\u{62A}\u{627}\u{628} \u{648}\u{642}\u{644}\u{645} ",
    ] {
        let typed: String = letters.repeat(8);
        let mut doc = placed(2, 1, 0, "end");
        let mut engine = String::from("end");
        let mut sent = std::collections::VecDeque::new();
        let mut most = 0;
        let take = |step: &Step, sent: &mut std::collections::VecDeque<Command>| {
            sent.extend(edits(step));
        };
        let apply = |engine: &mut String, command: Command| {
            let edit = match command {
                Command::Text(edit) => edit,
                Command::Type(typed) => typed.edit,
                Command::Doc(DocEdit::Erase { start, end, .. }) => TextEdit {
                    block: 1,
                    start,
                    end,
                    text: String::new(),
                },
                other => panic!("{other:?}"),
            };
            engine.replace_range(edit.start as usize..edit.end as usize, &edit.text);
        };
        for (index, letter) in typed.chars().enumerate() {
            let surface = doc.surface().unwrap();
            let step = if doc.takes_text() {
                let mut units: Vec<u16> = surface.text.encode_utf16().collect();
                let at = surface.select.1 as usize;
                let mut buffer = [0; 2];
                let letter = letter.encode_utf16(&mut buffer);
                units.splice(at..at, letter.iter().copied());
                let at = (at + letter.len()) as u32;
                doc.input(&String::from_utf16(&units).unwrap(), (at, at))
            } else {
                doc.text(&letter.to_string(), surface.select)
            };
            take(&step, &mut sent);
            most = most.max(sent.len());
            // Now and then a letter too many, taken away again before it is drawn.
            if index % 9 == 8 {
                let select = doc.surface().unwrap().select;
                take(&doc.text("!", select), &mut sent);
                let select = doc.surface().unwrap().select;
                let step = doc.key(Key::Backspace, select);
                if step.handled {
                    take(&step, &mut sent);
                } else {
                    // The browser does it, and says that nothing was selected.
                    let mut units: Vec<u16> = doc.surface().unwrap().text.encode_utf16().collect();
                    let at = select.1 - 1;
                    units.remove(at as usize);
                    doc.before_input(true);
                    let value = String::from_utf16(&units).unwrap();
                    take(&doc.input(&value, (at, at)), &mut sent);
                }
            }
            // The engine is five times slower than the typing.
            if index % 5 == 4 {
                if let Some(command) = sent.pop_front() {
                    apply(&mut engine, command);
                    let step = doc.advanced(sent.is_empty());
                    take(&step, &mut sent);
                    // A late answer about an older caret moves nothing.
                    let old = doc.asked();
                    doc.viewed(old, view(caret(1, 0, &engine)));
                }
            }
        }
        while let Some(command) = sent.pop_front() {
            apply(&mut engine, command);
            let step = doc.advanced(sent.is_empty());
            take(&step, &mut sent);
        }
        let wanted = format!("{typed}end");
        assert_eq!(engine, wanted);
        assert_eq!(doc.surface().unwrap().text, wanted);
        assert_eq!(doc.wanted().unwrap().byte as usize, typed.len());
        assert!(most as u32 <= MAX_AHEAD + 1, "{most} at once");
    }
}

/// An edit the shell cannot hand over is not built on. Those before it still count, and
/// the caret stays where the last of them put it.
#[test]
fn an_edit_that_is_refused_behind_others_does_not_take_the_caret_back() {
    let mut doc = placed(2, 1, 0, "");
    doc.input("a", (1, 1));
    doc.input("ab", (2, 2));
    let lost = edits(&doc.input("abc", (3, 3)));
    let step = doc.refused(&lost, WebErrorCode::Limit);
    // The letter is not thrown away either: it is kept beside the document.
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("c"));
    assert!(step.intents.is_empty() && doc.is_busy());
    assert!(asks(&doc.advanced(false)).is_empty());
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [typed_at(1, 2)]);
    located(&mut doc, caret(1, 2, "ab"));
    assert_eq!(edits(&doc.input("abd", (3, 3))), [text(1, 2, 2, "d")]);
}

/// A selection the browser makes while an arrow is on its way is the newer one.
#[test]
fn a_late_answer_does_not_take_a_newer_selection_away() {
    let mut doc = placed(3, 1, 8, "Alpha beta");
    doc.go(Motion::Right, false, (8, 8));
    let old = doc.asked();
    // Put at the end, by a screen reader or a script, and typed there.
    let step = doc.text(" ", (10, 10));
    assert_eq!(edits(&step), [text(1, 10, 10, " ")]);
    assert_eq!(
        doc.viewed(old, view(caret(1, 9, "Alpha beta"))),
        Step::default()
    );
    assert_eq!(doc.surface().unwrap().text, "Alpha beta ");
    assert_eq!(doc.surface().unwrap().select, (11, 11));
    // The same when the browser says so by itself.
    let mut doc = placed(3, 1, 8, "Alpha beta");
    doc.go(Motion::Right, false, (8, 8));
    let old = doc.asked();
    assert_eq!(locates(&doc.selected((2, 2))), [point(1, 2)]);
    assert_ne!(doc.asked(), old);
    doc.viewed(old, view(caret(1, 9, "Alpha beta")));
    assert_eq!(doc.wanted(), Some(point(1, 2)));
}

/// Backspace and Delete pressed ahead of the engine are not left to the browser, which is
/// not asked any more by then.
#[test]
fn a_letter_is_taken_away_also_when_the_key_had_to_wait() {
    for (key, range) in [(Key::Backspace, (1, 2)), (Key::Delete, (2, 3))] {
        let mut doc = placed(3, 1, 0, "first");
        doc.go(Motion::Down, false, (0, 0));
        assert!(doc.key(key, (0, 0)).handled);
        let step = doc.viewed(doc.asked(), view(caret(2, 2, "below")));
        assert_eq!(
            edits(&step),
            [Command::Doc(DocEdit::Erase {
                block: 2,
                start: range.0,
                end: range.1
            })]
        );
    }
}

/// What was selected goes along with the edit, for undo. An edit at a caret says nothing.
#[test]
fn an_edit_of_a_selection_says_what_was_selected() {
    let over = |anchor, focus| Selection { anchor, focus };
    let chosen = |step: &Step| -> Vec<Option<Selection>> {
        sent(step)
            .iter()
            .map(|command| match command {
                Command::Over(selection, _) => Some(*selection),
                _ => None,
            })
            .collect()
    };
    let within = Some(over(point(1, 4), point(1, 7)));
    let picked = || {
        let mut doc = placed(3, 1, 0, "one two");
        doc.selected((4, 7));
        doc
    };
    // Typed over with the letter it starts with: less is replaced than was selected.
    let step = picked().input("one t", (5, 5));
    assert_eq!(edits(&step), [text(1, 5, 7, "")]);
    assert_eq!(chosen(&step), [within]);
    assert_eq!(chosen(&picked().key(Key::Bold, (4, 7))), [within]);
    assert_eq!(chosen(&picked().key(Key::Clear, (4, 7))), [within]);
    assert_eq!(chosen(&picked().text("a\nb", (4, 7))), [within]);
    assert_eq!(chosen(&picked().erase(true, (4, 7))), [within]);

    // Backwards over two paragraphs, as it was selected.
    let mut doc = placed(3, 1, 0, "one two");
    doc.go(Motion::Up, true, (0, 0));
    let mut answer = view(caret(0, 2, "above"));
    answer.anchor = point(1, 3);
    doc.viewed(doc.asked(), answer);
    let step = doc.key(Key::Delete, doc.surface().unwrap().select);
    assert_eq!(chosen(&step), [Some(over(point(1, 3), point(0, 2)))]);

    // At a caret: a letter, a word made bold, one deleted, and the letter after a selection
    // was typed over.
    let mut doc = placed(3, 1, 7, "one two");
    assert_eq!(chosen(&doc.input("one twos", (8, 8))), [None]);
    assert_eq!(
        chosen(&placed(3, 1, 5, "one two").key(Key::Bold, (5, 5))),
        [None]
    );
    doc.before_input(true);
    assert_eq!(chosen(&doc.input("one two", (7, 7))), [None]);
    let mut doc = picked();
    assert_eq!(chosen(&doc.input("one x", (5, 5))), [within]);
    assert_eq!(chosen(&doc.input("one xy", (6, 6))), [None]);

    // The answer to undo can have a selection. It is the one in the text box then.
    doc.key(Key::Undo, (6, 6));
    doc.advanced(true);
    let mut answer = view(caret(1, 7, "one two"));
    answer.anchor = point(1, 4);
    doc.viewed(doc.asked(), answer);
    assert_eq!(doc.surface().unwrap().select, (4, 7));

    // Refused, what was typed over a selection is kept beside the document like any other.
    let mut doc = picked();
    let mut lost = sent(&doc.input("one x", (5, 5)));
    lost.extend(sent(&doc.input("one xy", (6, 6))));
    assert!(matches!(lost[..], [Command::Over(..), _]));
    let step = doc.rejected(WebErrorCode::Limit, &lost);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("xy"));
}

/// Phones compose nearly every word, and some browsers every letter that is not on the
/// keyboard. Such text takes its turn behind keys that still wait, as any other does.
#[test]
fn a_composed_word_does_not_overtake_the_keys_before_it() {
    // An arrow on its way.
    let mut doc = placed(3, 1, 3, "abc");
    doc.go(Motion::Left, false, (3, 3));
    doc.composition_start();
    let step = doc.composition_end("abc\u{E9}", (4, 4));
    assert!(step.intents.is_empty(), "{step:?}");
    let step = located(&mut doc, caret(1, 2, "abc"));
    assert_eq!(edits(&step), [text(1, 2, 2, "\u{E9}")]);
    assert_eq!(doc.surface().unwrap().text, "ab\u{E9}c");

    // An arrow that waits for the letters before it.
    let mut doc = placed(3, 1, 0, "");
    for (value, at) in [("a", 1), ("ab", 2), ("abc", 3)] {
        assert_eq!(edits(&doc.input(value, (at, at))).len(), 1);
    }
    assert!(doc.go(Motion::Left, false, (3, 3)).intents.is_empty());
    doc.composition_start();
    assert!(doc.composition_end("abc\u{E9}", (4, 4)).intents.is_empty());
    for _ in 0..2 {
        assert!(edits(&doc.advanced(false)).is_empty());
    }
    assert!(matches!(
        asks(&doc.advanced(true))[..],
        [CaretAsk::Move {
            motion: Motion::Left,
            ..
        }]
    ));
    let step = located(&mut doc, caret(1, 2, "abc"));
    assert_eq!(edits(&step), [text(1, 2, 2, "\u{E9}")]);

    // Letters that wait because the engine has as many as it takes.
    let mut doc = placed(3, 1, 0, "");
    let mut value = String::new();
    for at in 1..=MAX_AHEAD {
        value.push('a');
        assert_eq!(edits(&doc.input(&value, (at, at))).len(), 1);
    }
    assert!(doc.text("b", (MAX_AHEAD, MAX_AHEAD)).intents.is_empty());
    doc.composition_start();
    let end = MAX_AHEAD + 1;
    let step = doc.composition_end(&format!("{value}\u{E9}"), (end, end));
    assert!(step.intents.is_empty());
    doc.advanced(false);
    doc.advanced(false);
    assert_eq!(doc.surface().unwrap().text, format!("{value}b\u{E9}"));
}

/// Letters that are composed one by one, as Firefox does with those that are not on the
/// keyboard and phones do too, go in a word at a time when they wait. One by one, a slow engine
/// falls far behind.
#[test]
fn letters_composed_one_by_one_wait_as_words() {
    let mut doc = placed(3, 1, 0, "");
    let mut value = String::new();
    for at in 1..=MAX_AHEAD {
        value.push('a');
        assert_eq!(edits(&doc.input(&value, (at, at))).len(), 1);
    }
    let (first, second) = (
        "\u{643}\u{62A}\u{627}\u{628} ",
        "\u{643}\u{644}\u{645}\u{629}",
    );
    for letter in first.chars().chain(second.chars()) {
        doc.composition_start();
        let step = doc.composition_end(&format!("{value}{letter}"), (MAX_AHEAD + 1, MAX_AHEAD + 1));
        assert!(step.intents.is_empty(), "{step:?}");
    }
    for word in [first, second] {
        let put: Vec<String> = edits(&doc.advanced(false))
            .into_iter()
            .map(|command| match command {
                Command::Text(edit) | Command::Type(Typed { edit, .. }) => edit.text,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(put, [word]);
    }
    assert_eq!(
        doc.surface().unwrap().text,
        format!("{value}{first}{second}")
    );
}

/// A dictionary or a phone puts a word in place of one that stands there. Behind keys that
/// wait it still replaces that word, and is not put in beside it.
#[test]
fn a_corrected_word_replaces_the_old_one_also_when_it_had_to_wait() {
    let waiting = |composed: bool| {
        let mut doc = placed(3, 1, 3, "teh");
        doc.go(Motion::Right, false, (3, 3));
        let step = if composed {
            doc.composition_start();
            doc.composition_end("the", (3, 3))
        } else {
            doc.input("the", (3, 3))
        };
        assert!(step.intents.is_empty() && step.render);
        doc
    };
    for composed in [false, true] {
        let mut doc = waiting(composed);
        let step = located(&mut doc, caret(1, 3, "teh"));
        assert_eq!(edits(&step), [text(1, 1, 3, "he")]);
        let surface = doc.surface().unwrap();
        assert_eq!((surface.text.as_str(), surface.select), ("the", (3, 3)));
        // The caret went elsewhere: nothing is put in there. What was composed is kept.
        let mut doc = waiting(composed);
        let step = located(&mut doc, caret(2, 1, "below"));
        assert!(edits(&step).is_empty());
        assert_eq!(doc.surface().unwrap().text, "below");
        assert_eq!(doc.draft(), composed.then_some("he"));
    }
}

/// Cut deletes what the clipboard has, and nothing when it has nothing.
#[test]
fn a_cut_deletes_the_same_text_that_was_copied_and_only_then() {
    let selected = Selection {
        anchor: point(1, 4),
        focus: point(3, 3),
    };
    let mut doc = across();
    let step = doc.copy(true, (0, 3));
    assert_eq!(asks(&step), [CaretAsk::Copy(selected)]);
    assert!(edits(&step).is_empty() && doc.is_copying() && doc.is_busy());
    let step = doc.taken(doc.takes(), None);
    assert_eq!(step.notice, Some(Notice::Uncopied));
    assert!(edits(&step).is_empty() && !doc.is_copying());
    // The caret is behind the text now: what is typed next does not go in its place.
    assert_eq!(locates(&step), [point(3, 3)]);
    assert_eq!((doc.wide(), doc.wanted()), (None, Some(point(3, 3))));
    let mut doc = across();
    doc.copy(true, (0, 3));
    let number = doc.takes();
    let step = doc.taken(number, Some("nd\nThird\nFou".to_owned()));
    assert_eq!(edits(&step), [span((1, 4), (3, 3), "")]);
    // An answer that comes twice, or too late, deletes nothing more.
    assert_eq!(doc.taken(number, Some("x".to_owned())), Step::default());

    // Pressed at once after a longer selection was asked for: it is that one that goes. And
    // pasted at once, it is that text, and not what the clipboard had before.
    let mut doc = placed(3, 1, 3, "Second");
    assert!(doc.go(Motion::LineEnd, true, (3, 3)).handled);
    assert!(doc.copy(true, (3, 3)).intents.is_empty());
    assert!(doc.is_copying());
    assert!(doc.paste("before", (3, 3)).intents.is_empty());
    let answer = chosen(point(1, 3), caret(1, 6, "Second"), 0);
    let step = doc.viewed(doc.asked(), answer);
    assert_eq!(
        asks(&step),
        [CaretAsk::Copy(Selection {
            anchor: point(1, 3),
            focus: point(1, 6)
        })]
    );
    let step = doc.taken(doc.takes(), Some("ond".to_owned()));
    assert_eq!(edits(&step), [text(1, 3, 6, ""), text(1, 3, 3, "ond")]);
    // A copy leaves the text, and a press right after it does not take the copy away.
    let mut doc = across();
    doc.copy(false, (0, 3));
    let press = Point { x: 300, y: 200 };
    assert!(doc
        .press(press, Unit::Letter, Reach::New, (0, 3))
        .intents
        .is_empty());
    let step = doc.taken(doc.takes(), Some("nd".to_owned()));
    assert!(edits(&step).is_empty());
    assert!(matches!(asks(&step)[..], [CaretAsk::Hit { .. }]));
}

/// In a form field Enter starts no paragraph, and the mark of a note goes whole. Only the
/// engine knows what is there then, so what is typed next waits for it.
#[test]
fn what_is_typed_after_an_edit_only_the_engine_knows_goes_where_the_caret_is() {
    let with = |byte: u32, words: &str, runs: &[(u32, u8)]| {
        let mut doc = RichDocument::new();
        doc.place(point(1, byte));
        let runs = runs.iter().map(|(end, marks)| MarkRun {
            end: *end,
            marks: *marks,
        });
        let caret = Caret {
            runs: runs.collect(),
            ..caret(1, byte, words)
        };
        located(&mut doc, caret);
        doc
    };
    let mut doc = with(2, "Field", &[(5, marks::FIELD)]);
    let step = doc.key(Key::Enter, (2, 2));
    assert_eq!(
        edits(&step),
        [Command::Doc(DocEdit::Split {
            block: 1,
            offset: 2
        })]
    );
    assert!(doc.text("x", (2, 2)).intents.is_empty());
    assert_eq!(asks(&doc.advanced(true)), [CaretAsk::Changed(point(1, 2))]);
    let step = located(&mut doc, caret(1, 3, "Fi\neld"));
    assert_eq!(edits(&step), [text(1, 3, 3, "x")]);

    let mut doc = with(5, "ab[1]", &[(2, 0), (5, marks::OBJECT)]);
    doc.before_input(true);
    let step = doc.input("ab[1", (4, 4));
    assert_eq!(edits(&step), [erase(1, 4, 5)]);
    assert!(doc.text("x", (4, 4)).intents.is_empty());
    assert_eq!(asks(&doc.advanced(true)), [CaretAsk::Changed(point(1, 4))]);
    let step = located(&mut doc, caret(1, 2, "ab"));
    assert_eq!(edits(&step), [text(1, 2, 2, "x")]);
    // Beside such text a letter goes in as anywhere, without waiting.
    let mut doc = with(2, "ab[1]", &[(2, 0), (5, marks::OBJECT)]);
    assert_eq!(edits(&doc.input("abc[1]", (3, 3))), [text(1, 2, 2, "c")]);
    assert_eq!(edits(&doc.input("abcd[1]", (4, 4))).len(), 1);
}

/// What was typed behind a refused edit has no place any more. It is kept for its author.
#[test]
fn words_typed_behind_a_refused_edit_are_kept_and_said() {
    let mut doc = placed(3, 1, 0, "");
    let mut lost = edits(&doc.input("a", (1, 1)));
    lost.extend(edits(&doc.input("ab", (2, 2))));
    doc.before_input(true);
    lost.extend(edits(&doc.input("a", (1, 1))));
    lost.extend(edits(&doc.input("ac", (2, 2))));
    let step = doc.rejected(WebErrorCode::Limit, &lost);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("ac"));
    located(&mut doc, caret(1, 0, ""));
    // Kept beside the document it is not saved with it: leaving asks first.
    assert!(!doc.is_busy() && doc.is_loose());
    // Put in again and refused again, it is still there.
    let lost = edits(&doc.apply_draft((0, 0)));
    assert_eq!((lost.len(), doc.draft()), (1, None));
    let step = doc.rejected(WebErrorCode::Limit, &lost);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("ac"));
    located(&mut doc, caret(1, 0, ""));
    doc.discard_draft();
    assert!(!doc.is_loose());
    // More than one letter that never left the shell, with one that waited behind them.
    let mut doc = placed(3, 1, 0, "");
    let (mut value, mut lost) = (String::new(), Vec::new());
    for at in 1..=MAX_AHEAD {
        value.push('a');
        lost.extend(edits(&doc.input(&value, (at, at))));
    }
    doc.text("z", (MAX_AHEAD, MAX_AHEAD));
    let step = doc.refused(&lost[lost.len() - 2..], WebErrorCode::Limit);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("aaz"));
    assert_eq!(doc.wanted(), Some(point(1, MAX_AHEAD - 2)));
}

/// Edits of a stopped worker wait for a decision. No other edit is taken until then, so what
/// is typed waits too, is said to wait, and goes in afterwards.
#[test]
fn what_is_typed_while_old_edits_wait_for_a_decision_is_kept() {
    let mut doc = placed(3, 1, 2, "ab");
    assert!(!doc.is_loose());
    doc.suspend();
    doc.block(true, false);
    doc.resume();
    located(&mut doc, caret(1, 2, "ab"));
    assert!(doc.surface().unwrap().read_only && !doc.takes_text());
    let step = doc.text("c", (2, 2));
    assert_eq!(step.notice, Some(Notice::Waiting));
    assert!(step.intents.is_empty() && doc.is_loose());
    assert_eq!(doc.text("d", (2, 2)).notice, None);
    // They are taken now: only once they are in is it known what the text is.
    assert_eq!(doc.block(false, true), Step::default());
    let step = doc.block(false, false);
    assert_eq!(locates(&step), [point(1, 2)]);
    let step = located(&mut doc, caret(1, 2, "ab"));
    // Both letters, in their order, as one step to undo.
    let plain = FormatPatch::default();
    assert_eq!(edits(&step), [typed_with(1, 2, "cd", false, plain)]);
    let surface = doc.surface().unwrap();
    assert_eq!((surface.text.as_str(), surface.select), ("abcd", (4, 4)));
    assert!(doc.draft().is_none());

    // Taken and then refused, they are kept as text. What waits has nothing to do with
    // them: it goes in where the caret is.
    let mut doc = placed(3, 1, 2, "ab");
    doc.suspend();
    doc.block(true, false);
    doc.resume();
    located(&mut doc, caret(1, 2, "ab"));
    doc.text("c", (2, 2));
    doc.block(false, true);
    let step = doc.rejected(WebErrorCode::Limit, &[text(1, 0, 0, "old")]);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("old"));
    let step = doc.block(false, false);
    assert_eq!(locates(&step), [point(1, 2)]);
    let step = located(&mut doc, caret(1, 2, "ab"));
    assert_eq!(edits(&step), [text(1, 2, 2, "c")]);
    // An arrow on its way is nothing that could be lost.
    let mut doc = placed(3, 1, 2, "ab");
    doc.go(Motion::Left, false, (2, 2));
    assert!(doc.is_busy() && !doc.is_loose());
}

/// The clipboard refuses a cut that was pressed ahead of the engine, with more done since.
/// The message says that nothing was deleted, and nothing is.
#[test]
fn a_refused_cut_is_not_done_by_what_was_pressed_after_it() {
    // Selected on to the end of the document, or back to where it starts.
    for back in [false, true] {
        let waiting = || {
            let mut doc = placed(5, 1, 3, "Second");
            let motion = if back { Motion::Start } else { Motion::End };
            doc.go(motion, true, (3, 3));
            doc.copy(true, (3, 3));
            doc
        };
        // The end of what is selected, and the paragraph the caret is in then.
        let (end, words) = if back {
            (point(1, 3), "Second")
        } else {
            (point(4, 5), "Fifth")
        };
        let selected = |doc: &mut RichDocument| {
            let to = if back {
                caret(0, 0, "First")
            } else {
                caret(4, 5, words)
            };
            let step = doc.viewed(doc.asked(), chosen(point(1, 3), to, 0));
            assert!(matches!(asks(&step)[..], [CaretAsk::Copy(_)]), "{step:?}");
        };
        // Its answer, and that of the engine where the paragraph is not known.
        let refused = |doc: &mut RichDocument| {
            let step = doc.taken(doc.takes(), None);
            assert_eq!(step.notice, Some(Notice::Uncopied));
            assert_eq!((doc.wide(), doc.is_wide()), (None, false));
            let mut done = edits(&step);
            if back {
                assert!(done.is_empty());
                assert_eq!(locates(&step), [end]);
                done = edits(&located(doc, caret(end.block, end.byte, words)));
            }
            done
        };

        let mut doc = waiting();
        doc.text("new", (3, 3));
        selected(&mut doc);
        assert_eq!(
            refused(&mut doc),
            [text(end.block, end.byte, end.byte, "new")]
        );

        // A paste of the text that was not copied is dropped, and the letter after it stays.
        let mut doc = waiting();
        doc.paste("older", (3, 3));
        doc.text("x", (3, 3));
        selected(&mut doc);
        assert_eq!(
            refused(&mut doc),
            [text(end.block, end.byte, end.byte, "x")]
        );

        // One that belongs to a later copy is that one's.
        let mut doc = waiting();
        doc.paste("older", (3, 3));
        doc.copy(false, (3, 3));
        doc.paste("own", (3, 3));
        selected(&mut doc);
        // Nothing is selected any more, so that copy takes nothing.
        assert_eq!(
            refused(&mut doc),
            [text(end.block, end.byte, end.byte, "own")]
        );
    }
    // The worker stops before it answers: the same.
    let mut doc = across();
    doc.copy(true, (0, 3));
    doc.paste("older", (0, 3));
    assert_eq!(doc.suspend().notice, Some(Notice::Uncopied));
    assert_eq!(locates(&doc.resume()), [point(3, 3)]);
    assert!(edits(&located(&mut doc, caret(3, 3, "Fourth"))).is_empty());
    assert!(!doc.is_busy());
}

/// A copy with nothing selected leaves the clipboard alone, and a paste behind it is of
/// what the clipboard has, not of an older copy from here.
#[test]
fn a_paste_behind_an_empty_copy_is_of_what_the_clipboard_has() {
    let mut doc = across();
    doc.copy(false, (0, 3));
    doc.taken(doc.takes(), Some("old".to_owned()));
    doc.go(Motion::Right, false, (0, 3));
    doc.copy(false, (0, 3));
    assert!(doc.is_copying());
    doc.paste("newer", (0, 3));
    let step = located(&mut doc, caret(3, 3, "Fourth"));
    assert_eq!(edits(&step), [text(3, 3, 3, "newer")]);
    // Nothing on the clipboard either: nothing is done, also not to a selection.
    let mut doc = placed(3, 1, 3, "Second");
    doc.go(Motion::Right, false, (3, 3));
    doc.copy(false, (3, 3));
    doc.paste("", (3, 3));
    assert!(edits(&located(&mut doc, caret(1, 4, "Second"))).is_empty());
}

/// Each copy has a number, so that the shell can give each its own place on the clipboard.
#[test]
fn two_copies_that_wait_are_told_apart() {
    let mut doc = placed(3, 1, 0, "Second");
    doc.go(Motion::Right, true, (0, 0));
    doc.copy(false, (0, 0));
    let first = doc.copies();
    doc.go(Motion::Right, true, (0, 0));
    doc.copy(false, (0, 0));
    let second = doc.copies();
    assert_ne!(first, second);
    let answer = |to| chosen(point(1, 0), caret(1, to, "Second"), 0);
    doc.viewed(doc.asked(), answer(1));
    assert_eq!(doc.takes(), first);
    let step = doc.taken(first, Some("S".to_owned()));
    assert!(matches!(asks(&step)[..], [CaretAsk::Move { .. }]));
    doc.viewed(doc.asked(), answer(2));
    assert_eq!(doc.takes(), second);
    assert_eq!(doc.taken(first, Some("S".to_owned())), Step::default());
    assert!(doc.taken(second, Some("Se".to_owned())).handled);
    assert!(!doc.is_copying());
}

/// Dictation and spelling menus write into the text box, also while its paragraph is being
/// looked up. What they write goes in, or is kept when its place is gone.
#[test]
fn words_dictated_while_the_paragraph_is_unknown_are_not_lost() {
    let unknown = || {
        let mut doc = placed(3, 1, 3, "teh");
        doc.key(Key::Undo, (3, 3));
        let step = doc.input("the", (3, 3));
        assert!(step.intents.is_empty() && step.render && doc.is_loose());
        doc.advanced(true);
        doc
    };
    let mut doc = unknown();
    let step = located(&mut doc, caret(1, 3, "teh"));
    assert_eq!(edits(&step), [text(1, 1, 3, "he")]);
    let mut doc = unknown();
    let step = located(&mut doc, caret(1, 0, ""));
    assert!(edits(&step).is_empty());
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some("he"));
}

/// Bold with nothing selected formats the word the caret is in. Where words begin and end
/// is as the tables of Unicode have it, without having them in the page.
#[test]
fn a_word_is_what_the_rules_of_unicode_say() {
    use maktab_web::graphemes::{is_boundary, word_around};
    use unicode_segmentation::UnicodeSegmentation;
    for sample in [
        "One two, three. (four) five-six",
        "don't can\u{2019}t a.b e.g. x:y 1,5 3.14 1.a a1b2 10:30 snake_case __",
        "caf\u{E9} cafe\u{301} na\u{EF}ve stra\u{DF}e \u{41F}\u{440}\u{438}\u{432}\u{435}\u{442}",
        "\u{645}\u{64F}\u{62D}\u{64E}\u{645}\u{651}\u{64E}\u{62F}\u{64C} \u{643}\u{640}\u{62A}\u{627}\u{628}\u{60C} \u{661}\u{662}\u{66B}\u{663} \u{661}\u{60C}\u{662}",
        "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{928}\u{92E}\u{938}\u{94D}\u{924}\u{947} \u{D55C}\u{AE00} \u{D55C}",
        "\u{65E5}\u{672C}\u{8A9E}\u{306E}\u{6587} \u{30AB}\u{30BF}\u{30AB}\u{30CA} \u{E20}\u{E32}\u{E29}\u{E32}",
        "\u{1F468}\u{200D}\u{1F469} ok\u{1F600}ok \u{1F1F8}\u{1F1E6}",
        // Hebrew short forms, with their own signs and with the ones on a keyboard.
        "\u{5E6}\u{5D4}\u{5F4}\u{5DC} \u{5E6}\u{5D4}\"\u{5DC} \u{5E8}\u{5F3} \u{5E8}' \"\u{5E9}\u{5DC}\" a\"b",
        // Signs that are not seen, inside a word, behind it and beside a mark in it.
        "so\u{AD}ft \u{643}\u{200F}\u{62A}\u{61C}\u{628}\u{200F} a\u{200E}'\u{200E}b 1\u{200E},\u{2060}5 \u{200E}a\u{202A}b\u{202C}, c",
        "",
    ] {
        for at in (0..=sample.len()).filter(|at| is_boundary(sample, *at)) {
            let wanted = sample
                .split_word_bound_indices()
                .map(|(start, word)| (start, start + word.len(), word))
                .find(|(start, end, _)| *start < at && at < *end)
                .filter(|(.., word)| word.chars().any(char::is_alphanumeric))
                .map(|(start, end, _)| (start, end));
            assert_eq!(word_around(sample, at), wanted, "{at} in {sample:?}");
        }
    }
}

/// A text longer than the engine takes at once is sent in parts it takes, cut after a
/// paragraph or between letters with their marks. What does not go in is kept.
#[test]
fn a_long_paste_is_cut_into_parts_and_what_is_refused_of_it_is_kept() {
    let part = |command: &Command| match command {
        Command::Span(SpanEdit {
            change: SpanChange::Replace(text) | SpanChange::More(text),
            ..
        }) => text.clone(),
        other => panic!("{other:?}"),
    };
    // A letter with three marks: seven bytes that stay together, and never fit evenly.
    let letter = "e\u{301}\u{302}\u{303}";
    let line = letter.repeat(MAX_PARAGRAPH_BYTES / letter.len() - 1);
    let texts = [
        format!("{line}\n{line}\nend"),
        format!("ab\n{line}\n\n{line}"),
        format!("{}\n", "short line\n".repeat(40_000)),
        format!("one\n{}", "\u{645}\u{64F}".repeat(MAX_PARAGRAPH_BYTES / 4)),
    ];
    for text in &texts {
        let mut doc = placed(3, 1, 0, "");
        let sent = edits(&doc.text(text, (0, 0)));
        assert!(sent.len() > 1);
        let parts: Vec<String> = sent.iter().map(part).collect();
        assert_eq!(&parts.concat(), text);
        for (index, text) in parts.iter().enumerate() {
            assert!(!text.is_empty() && text.len() <= MAX_PARAGRAPH_BYTES);
            assert!(!text.starts_with(['\u{301}', '\u{302}', '\u{303}', '\u{64F}']));
            let more = matches!(&sent[index], Command::Span(edit) if matches!(edit.change, SpanChange::More(_)));
            assert_eq!(more, index > 0);
        }
        // The first part is in and the next is not: the rest is kept, that is said, and the
        // engine is asked where the text that is in ends.
        doc.advanced(false);
        let step = doc.rejected(WebErrorCode::Limit, &sent[1..]);
        assert_eq!(step.notice, Some(Notice::Untaken));
        assert_eq!(doc.draft(), Some(&*parts[1..].concat()));
        assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
        // Also when it is the last one.
        let mut doc = placed(3, 1, 0, "");
        let sent = edits(&doc.text(text, (0, 0)));
        for _ in 1..sent.len() {
            doc.advanced(false);
        }
        let step = doc.rejected(WebErrorCode::Limit, &sent[sent.len() - 1..]);
        assert_eq!(step.notice, Some(Notice::Untaken));
        assert_eq!(doc.draft(), parts.last().map(String::as_str));
    }

    // A paragraph no document holds: nothing of it is sent, so the document is as it was.
    let long = format!("a\n{}", "x".repeat(MAX_PARAGRAPH_BYTES + 1));
    let mut doc = placed(3, 1, 0, "");
    let step = doc.text(&long, (0, 0));
    assert!(step.intents.is_empty());
    assert_eq!(step.notice, Some(Notice::Rejected));
    // Also when it has no line break at all.
    let step = placed(3, 1, 0, "").text(&long[2..], (0, 0));
    assert!(step.intents.is_empty());
    assert_eq!(step.notice, Some(Notice::Rejected));
    // With what stands before and behind the caret it is too long as well.
    let full = "x".repeat(MAX_PARAGRAPH_BYTES);
    for text in [format!("{full}\n"), format!("\n{full}")] {
        let step = placed(3, 1, 1, "ab").text(&text, (1, 1));
        assert!(step.intents.is_empty());
        assert_eq!(step.notice, Some(Notice::Rejected));
        assert!(!placed(3, 1, 0, "").text(&text, (0, 0)).intents.is_empty());
    }
}

/// Tab and Shift+Tab over several list items, as in Word: all of them, as one step.
#[test]
fn tab_over_several_list_items_moves_all_of_them() {
    let ends = |level| {
        let runs = [(4, marks::MARKER), (8, 0)];
        chosen(
            point(1, 5),
            formatted(3, "3.  Item", &runs, level),
            marks::MARKER,
        )
    };
    for (key, deeper, level) in [(Key::Indent, true, 1), (Key::Outdent, false, 0)] {
        // The caret can stand behind the list.
        for list in [Some(0), None] {
            let mut doc = placed(5, 3, 8, "3.  Item");
            doc.go(Motion::Up, true, (8, 8));
            doc.viewed(doc.asked(), ends(list));
            assert_eq!(doc.marks((4, 8)), 0);
            let select = doc.surface().unwrap().select;
            let step = doc.key(key, select);
            assert!(step.handled);
            let [Command::Over(selection, edit)] = &sent(&step)[..] else {
                panic!("{step:?}");
            };
            assert_eq!(selection.anchor, point(1, 5));
            let Command::Span(edit) = &**edit else {
                panic!("{edit:?}");
            };
            assert_eq!((edit.from.0, edit.to.0), (1, 3));
            assert_eq!(edit.change, SpanChange::Shift(deeper));
            assert_eq!(step.notice, list.map(|_| Notice::List(Some(level))));
            // The engine says where the selection is now. What is typed meanwhile waits.
            assert!(doc.text("x", select).intents.is_empty());
            let step = doc.advanced(true);
            assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
            let step = doc.viewed(doc.asked(), ends(Some(level)));
            assert_eq!(edits(&step).len(), 1);
        }
    }
    // Without a list item in it Tab is the page's.
    let mut doc = placed(5, 3, 2, "Text");
    doc.go(Motion::Up, true, (2, 2));
    doc.viewed(doc.asked(), chosen(point(1, 1), caret(3, 2, "Text"), 0));
    let select = doc.surface().unwrap().select;
    assert_eq!(doc.key(Key::Indent, select), Step::default());
}

/// A caret that cannot be shown where the text ends is not looked for in front of it: what is
/// typed would go in there. It is kept beside the document, in the body, in a cell and in a
/// new document.
#[test]
fn what_is_typed_in_a_paragraph_that_is_too_long_goes_nowhere_else() {
    let cell = CellAt {
        block: 4,
        row: 1,
        col: 0,
    };
    for (cell, block) in [(None, 1), (Some(cell), 1), (None, 0)] {
        let mut doc = placed(3, block, 0, "");
        doc.press(Point { x: 1, y: 1 }, Unit::Letter, Reach::New, (0, 0));
        let mut at = view(caret(block, 0, ""));
        at.cell = cell;
        doc.viewed(doc.asked(), at);
        assert_eq!(edits(&doc.text("short\nlong", (0, 0))).len(), 1);
        for letter in ["x", "y"] {
            assert!(doc.text(letter, (0, 0)).intents.is_empty(), "it waits");
        }
        assert_eq!(asks(&doc.advanced(true)).len(), 1);
        let step = locate_failed(&mut doc, WebErrorCode::Limit);
        assert!(step.intents.is_empty(), "no other place is looked for");
        assert_eq!(step.notice, Some(Notice::TooLong));
        assert_eq!(doc.draft(), Some("xy"));
        assert!(doc.surface().is_none() && !doc.is_busy() && doc.is_loose());

        // What comes after it goes there too, and is not said again.
        let step = doc.text("z", (5, 5));
        assert!(step.handled && step.intents.is_empty() && step.notice.is_none());
        doc.key(Key::Enter, (0, 0));
        doc.text("w", (0, 0));
        assert_eq!(doc.draft(), Some("xyz\nw"));
        assert_eq!(doc.wanted().unwrap().block, block + 1);

        // From there a key moves on, and undo takes the text out again.
        let mut on = doc.clone();
        let step = on.go(Motion::Up, false, (0, 0));
        assert!(matches!(asks(&step)[..], [CaretAsk::Move { .. }]));
        located(&mut on, caret(0, 0, "ab"));
        assert_eq!(on.surface().unwrap().text, "ab");
        assert_eq!(edits(&on.text("c", (0, 0))), [text(0, 0, 0, "c")]);
        let step = doc.key(Key::Undo, (0, 0));
        assert_eq!(edits(&step), [Command::Doc(DocEdit::Undo)]);
        assert!(matches!(
            asks(&doc.advanced(true))[..],
            [CaretAsk::Changed(_)]
        ));
        located(&mut doc, caret(block, 0, ""));
        assert!(doc.takes_text());
        assert_eq!(doc.draft(), Some("xyz\nw"));
    }

    // A press in such a paragraph leaves the caret where it is, but not what was typed for it.
    let mut doc = placed(4, 1, 0, "middle");
    doc.go(Motion::Down, false, (0, 0));
    doc.text("x", (0, 0));
    let step = locate_failed(&mut doc, WebErrorCode::Limit);
    assert!(step.intents.is_empty());
    assert_eq!(doc.draft(), Some("x"));
    assert_eq!(doc.surface().unwrap().text, "middle");
}

/// With nothing to do again the caret is where it was. In a paragraph that cannot be shown it
/// stays there, and what is typed goes on being kept, not into the paragraph shown before.
#[test]
fn a_refused_undo_or_redo_leaves_the_caret_in_its_paragraph() {
    let cell = CellAt {
        block: 4,
        row: 1,
        col: 0,
    };
    for cell in [None, Some(cell)] {
        for (key, edit) in [(Key::Redo, DocEdit::Redo), (Key::Undo, DocEdit::Undo)] {
            let lost = [Command::Doc(edit)];
            let mut doc = placed(3, 1, 0, "");
            doc.press(Point { x: 1, y: 1 }, Unit::Letter, Reach::New, (0, 0));
            let mut at = view(caret(1, 0, ""));
            at.cell = cell;
            doc.viewed(doc.asked(), at);
            doc.text("short\nlong", (0, 0));
            doc.text("x", (0, 0));
            doc.advanced(true);
            locate_failed(&mut doc, WebErrorCode::Limit);
            assert_eq!(doc.draft(), Some("x"));
            let wanted = doc.wanted();
            assert_eq!(wanted.unwrap().block, 2);

            // Refused by the engine, and by the page before it gets there.
            for by_page in [false, true] {
                assert_eq!(edits(&doc.key(key, (0, 0))), lost);
                // Typed before the answer.
                assert!(doc.text("y", (0, 0)).intents.is_empty());
                let step = if by_page {
                    doc.refused(&lost, WebErrorCode::Conflict)
                } else {
                    doc.rejected(WebErrorCode::Conflict, &lost)
                };
                assert!(step.intents.is_empty(), "no other place is looked for");
                assert_eq!(step.notice, None);
                assert!(doc.text("z", (0, 0)).intents.is_empty());
                assert_eq!((doc.wanted(), doc.cell()), (wanted, cell));
                assert!(doc.surface().is_none() && !doc.is_busy() && doc.is_loose());
            }
            assert_eq!(doc.draft(), Some("xyzyz"));

            // Any other edit that is refused does not send the caret back either.
            let step = doc.rejected(WebErrorCode::Limit, &[text(2, 0, 0, "q")]);
            let place = |at: TextPoint| (at.block, at.byte);
            assert_eq!(
                locates(&step).into_iter().map(place).collect::<Vec<_>>(),
                [place(wanted.unwrap())]
            );
        }
    }

    // In text that is shown, right behind letters or a paste the engine has not shown yet.
    let redo = [Command::Doc(DocEdit::Redo)];
    let ready = || {
        let mut doc = placed(3, 1, 0, "");
        assert_eq!(edits(&doc.text("pasted", (0, 0))).len(), 1);
        assert_eq!(edits(&doc.key(Key::Redo, (6, 6))), redo);
        doc.text("!", (6, 6));
        doc
    };
    let mut doc = ready();
    doc.advanced(false);
    let step = doc.rejected(WebErrorCode::Conflict, &redo);
    assert_eq!(locates(&step), [typed_at(1, 6)]);
    let step = located(&mut doc, caret(1, 6, "pasted"));
    assert_eq!(edits(&step), [text(1, 6, 6, "!")]);
    // The paste is still on its way when the page refuses the redo.
    let mut doc = ready();
    let step = doc.refused(&redo, WebErrorCode::Limit);
    assert!(step.intents.is_empty());
    let step = doc.advanced(true);
    assert_eq!(locates(&step), [typed_at(1, 6)]);
    let step = located(&mut doc, caret(1, 6, "pasted"));
    assert_eq!(edits(&step), [text(1, 6, 6, "!")]);
}

/// When the page itself cannot hand over the later parts of a long text, the caret goes to
/// the end of the part that went.
#[test]
fn a_long_paste_the_page_cannot_hand_over_keeps_its_place() {
    let line = "x".repeat(MAX_PARAGRAPH_BYTES - 10);
    let long = [&*line; 4].join("\n");
    let mut doc = placed(3, 1, 0, "");
    assert_eq!(edits(&doc.input("a", (1, 1))).len(), 1);
    let sent = edits(&doc.text(&long, (1, 1)));
    assert_eq!(sent.len(), 4);
    let step = doc.refused(&sent[2..], WebErrorCode::Limit);
    assert_eq!(step.notice, Some(Notice::Untaken));
    assert_eq!(doc.draft().map(str::len), Some(2 * line.len() + 1));
    // Two parts went, each a paragraph.
    let wanted = doc.wanted().unwrap();
    assert_eq!((wanted.block, wanted.byte), (3, 0));
    // The letter and the two parts are answered. The engine says where the last one ended.
    assert!(asks(&doc.advanced(false)).is_empty());
    assert!(asks(&doc.advanced(false)).is_empty());
    assert!(matches!(
        asks(&doc.advanced(true))[..],
        [CaretAsk::Changed(_)]
    ));
}

/// Of a selection made upwards the paragraph it began in is not known here. Where a text of
/// several lines ends, behind the number of a list item, the engine says.
#[test]
fn a_text_over_a_selection_made_upwards_ends_where_the_engine_says() {
    let mut doc = placed(5, 1, 0, "One");
    doc.go(Motion::Up, true, (0, 0));
    let mut at = view(caret(1, 0, "One"));
    at.anchor = point(3, 7);
    doc.viewed(doc.asked(), at);
    assert_eq!(edits(&doc.text("a\nb", (0, 3))).len(), 1);
    assert!(
        doc.text("c", (0, 3)).intents.is_empty(),
        "it waits for that"
    );
    assert!(matches!(
        asks(&doc.advanced(true))[..],
        [CaretAsk::Changed(_)]
    ));
    let step = located(&mut doc, caret(2, 5, "2.  b"));
    assert_eq!(edits(&step), [text(2, 5, 5, "c")]);
}

/// A press on the page right after opening, with the answer still to come.
fn pressed(at: Point) -> RichDocument {
    let mut doc = RichDocument::new();
    let step = doc.press(at, Unit::Letter, Reach::New, (0, 0));
    assert!(matches!(asks(&step)[..], [CaretAsk::Hit { .. }]));
    doc
}

const HERE: Point = Point { x: 1, y: 1 };

#[test]
fn text_typed_before_the_first_caret_goes_in_at_that_caret() {
    // Right after opening: the first paragraph is asked for, and the answer is late.
    let mut doc = RichDocument::new();
    doc.enter();
    // The first letter tells what it is before it comes, the second one does not.
    assert!(doc.text("E", (0, 0)).intents.is_empty());
    let step = doc.input("d", (1, 1));
    assert!(step.intents.is_empty() && step.render);
    assert!(doc.is_busy() && doc.is_loose(), "a save waits for it");
    let step = located(&mut doc, caret(0, 0, "First"));
    assert_eq!(edits(&step), [text(0, 0, 0, "Ed")], "one edit, one undo");
    assert!(step.render && step.notice.is_none());
    let surface = doc.surface().unwrap();
    assert_eq!((surface.text.as_str(), surface.select), ("EdFirst", (2, 2)));
    // Typing goes on from there.
    let step = doc.input("EdiFirst", (3, 3));
    assert_eq!(edits(&step), [text(0, 2, 2, "i")]);
    doc.advanced(false);
    settle(&mut doc, "EdiFirst");
    assert!(!doc.is_busy() && doc.draft().is_none());

    // After a press on the page it goes where the press was.
    let mut doc = pressed(HERE);
    doc.input(BASE, (2, 2));
    let step = located(&mut doc, caret(1, 3, "abc"));
    assert_eq!(edits(&step), [text(1, 3, 3, BASE)]);

    // Text that is asked for once the worker is back waits as well.
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.enter();
    doc.input(BASE, (2, 2));
    assert_eq!(locates(&doc.resume()), [point(0, 0)]);
    let step = located(&mut doc, caret(0, 0, "abc"));
    assert_eq!(edits(&step), [text(0, 0, 0, BASE)]);

    // What was taken back before the caret came is taken back in the text too.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.text("a", (0, 0));
    doc.text("b", (0, 0));
    assert!(doc.key(Key::Backspace, (0, 0)).handled);
    doc.text("c", (0, 0));
    let step = located(&mut doc, caret(0, 0, ""));
    let erased = Command::Doc(DocEdit::Erase {
        block: 0,
        start: 1,
        end: 2,
    });
    assert_eq!(
        edits(&step),
        [text(0, 0, 0, "ab"), erased, text(0, 1, 1, "c")]
    );
    assert_eq!(doc.surface().unwrap().text, "ac");

    // Another document gets nothing of it.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.input("secret", (6, 6));
    doc.reset();
    doc.enter();
    assert!(edits(&located(&mut doc, caret(0, 0, "First"))).is_empty());
}

#[test]
fn presses_and_keys_before_the_first_caret_keep_their_order() {
    // A press, Enter and a letter that the input element shows for a moment.
    let mut doc = pressed(HERE);
    assert!(doc.key(Key::Enter, (0, 0)).handled);
    assert!(doc.text("x", (1, 1)).intents.is_empty());
    let step = located(&mut doc, caret(1, 3, "abc"));
    let split = Command::Doc(DocEdit::Split {
        block: 1,
        offset: 3,
    });
    assert_eq!(edits(&step), [split, text(2, 0, 0, "x")]);
    doc.advanced(false);
    settle(&mut doc, "x");
    assert_eq!(edits(&doc.input("xy", (2, 2))), [typed(2, 1, "y")]);

    // Two presses, each with its letter.
    let mut doc = pressed(HERE);
    doc.text("a", (0, 0));
    let there = Point { x: 1, y: 90 };
    let step = doc.press(there, Unit::Letter, Reach::New, (0, 0));
    assert!(step.intents.is_empty());
    doc.text("b", (0, 0));
    let step = located(&mut doc, caret(1, 0, ""));
    assert_eq!(edits(&step), [text(1, 0, 0, "a")]);
    let step = doc.advanced(true);
    assert!(matches!(asks(&step)[..], [CaretAsk::Hit { point, .. }] if point == there));
    let step = located(&mut doc, caret(4, 2, "ab"));
    assert_eq!(edits(&step), [text(4, 2, 2, "b")]);

    // Tab is the page's: the keyboard can leave.
    let mut doc = pressed(HERE);
    assert_eq!(doc.key(Key::Indent, (0, 0)), Step::default());
}

#[test]
fn a_word_composed_before_the_first_caret_is_kept() {
    // The caret comes while the word is composed. It is dropped, and asked for again.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.composition_start();
    doc.input(COMPOSED, (3, 3));
    assert_eq!(
        located(&mut doc, caret(0, 0, "First")),
        Step::default(),
        "a composing surface is left alone"
    );
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(locates(&step), [point(0, 0)]);
    assert!(doc.draft().is_none() && step.notice.is_none());
    let step = located(&mut doc, caret(0, 0, "First"));
    assert_eq!(edits(&step), [text(0, 0, 0, COMPOSED)]);

    // The answer to a press comes meanwhile: the word goes where the press was, or waits
    // for review when there is no text.
    let mut doc = pressed(HERE);
    doc.composition_start();
    assert_eq!(located(&mut doc, caret(1, 3, "abc")), Step::default());
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(locates(&step), [point(1, 3)]);
    let step = located(&mut doc, caret(1, 3, "abc"));
    assert_eq!(edits(&step), [text(1, 3, 3, COMPOSED)]);
    let mut doc = pressed(HERE);
    doc.composition_start();
    locate_failed(&mut doc, WebErrorCode::Unsupported);
    let step = doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(step.notice, Some(Notice::Conflict));
    assert_eq!(doc.draft(), Some(COMPOSED));

    // A cancelled one leaves nothing, and the caret still comes.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.composition_start();
    located(&mut doc, caret(0, 0, "First"));
    let step = doc.composition_end("", (0, 0));
    assert_eq!(locates(&step), [point(0, 0)]);
    assert!(edits(&located(&mut doc, caret(0, 0, "First"))).is_empty());
}

#[test]
fn text_typed_with_no_paragraph_to_go_to_waits_for_review() {
    // A table only: the search ends past the last block.
    let mut searched = RichDocument::new();
    searched.enter();
    searched.input("Edited", (6, 6));
    let step = locate_failed(&mut searched, WebErrorCode::Unsupported);
    assert_eq!(asks(&step).len(), 1);
    assert!(searched.draft().is_none());
    let found = locate_failed(&mut searched, WebErrorCode::Conflict);
    // A press where there is no text.
    let mut missed = pressed(HERE);
    missed.input("Edited", (6, 6));
    let nothing = locate_failed(&mut missed, WebErrorCode::Unsupported);
    // The worker stops before it has answered the press.
    let mut stopped = pressed(HERE);
    stopped.input("Edited", (6, 6));
    assert!(stopped.suspend().notice.is_none());
    // It is asked again, and there is no text there.
    assert!(matches!(
        asks(&stopped.resume())[..],
        [CaretAsk::Hit { point: HERE, .. }]
    ));
    let again = locate_failed(&mut stopped, WebErrorCode::Unsupported);
    for (mut doc, step) in [(searched, found), (missed, nothing), (stopped, again)] {
        assert_eq!(step.notice, Some(Notice::Conflict));
        assert!(step.render && edits(&step).is_empty() && !doc.is_busy());
        assert_eq!(doc.draft(), Some("Edited"));
        // What is typed after that joins it, and is not said again. Then a press finds text.
        let step = doc.input("!", (1, 1));
        assert!(step.render && step.notice.is_none() && !doc.is_busy());
        assert_eq!(doc.draft(), Some("Edited!"));
        doc.press(HERE, Unit::Letter, Reach::New, (0, 0));
        located(&mut doc, caret(0, 2, "ab"));
        assert_eq!(edits(&doc.apply_draft((2, 2))), [text(0, 2, 2, "Edited!")]);
    }

    // Asked for while a press is looked up, the draft goes in where that brings the caret.
    // Until then it is still kept, and it is not asked for twice.
    let missed = || {
        let mut doc = pressed(HERE);
        doc.input("Edited", (6, 6));
        locate_failed(&mut doc, WebErrorCode::Unsupported);
        assert!(!doc.draft_can_wait(), "nothing was pressed");
        doc.press(HERE, Unit::Letter, Reach::New, (0, 0));
        assert!(doc.draft_can_wait());
        assert!(edits(&doc.apply_draft((0, 0))).is_empty());
        assert_eq!(doc.draft(), Some("Edited"));
        assert!(!doc.draft_can_wait());
        doc
    };
    let mut doc = missed();
    let step = located(&mut doc, caret(0, 2, "ab"));
    assert_eq!(edits(&step), [text(0, 2, 2, "Edited")]);
    assert!(step.render && doc.draft().is_none());
    // Where there is no text again, it is kept.
    let mut doc = missed();
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    assert!(edits(&step).is_empty() && !doc.is_busy());
    assert_eq!(doc.draft(), Some("Edited"));

    // A paragraph that went away under the caret: only what is typed after it is new.
    let mut doc = placed(1, 0, 0, "old");
    doc.undo();
    doc.advanced(true);
    locate_failed(&mut doc, WebErrorCode::Conflict);
    assert!(doc.surface().is_none() && doc.draft().is_none());
    doc.input("new", (3, 3));
    assert_eq!(doc.draft(), Some("new"));
}

/// Behind a slow engine the letters of a word go together, and undo takes back the same words
/// as when each letter goes alone.
#[test]
fn letters_that_wait_go_a_word_at_a_time() {
    let mut doc = placed(2, 1, 0, "");
    let mut value = String::new();
    for at in 1..=MAX_AHEAD {
        value.push('a');
        assert_eq!(edits(&doc.input(&value, (at, at))).len(), 1);
    }
    for letter in ["b", "c", " ", " ", "d", "e"] {
        assert!(doc.text(letter, (MAX_AHEAD, MAX_AHEAD)).intents.is_empty());
    }
    doc.key(Key::Enter, (MAX_AHEAD, MAX_AHEAD));
    doc.text("f", (MAX_AHEAD, MAX_AHEAD));
    let run = |at: u32, text: &str, join: bool| {
        Command::Type(Typed {
            edit: TextEdit {
                block: 1,
                start: at,
                end: at,
                text: text.to_owned(),
            },
            join,
            format: FormatPatch::default(),
        })
    };
    // The word goes on with its first letters. The next word is a step of its own.
    let end = MAX_AHEAD;
    assert_eq!(edits(&doc.advanced(false)), [run(end, "bc  ", true)]);
    assert_eq!(edits(&doc.advanced(false)), [run(end + 4, "de", false)]);
    let split = Command::Doc(DocEdit::Split {
        block: 1,
        offset: end + 6,
    });
    assert_eq!(edits(&doc.advanced(false)), [split]);
    assert_eq!(edits(&doc.advanced(false)), [text(2, 0, 0, "f")]);
}

#[test]
fn text_that_waits_for_a_worker_that_stopped_for_good_is_shown() {
    // Before the first caret, and behind a caret that is there.
    let mut early = RichDocument::new();
    early.enter();
    early.text("a", (0, 0));
    let mut late = placed(1, 0, 0, "old");
    late.suspend();
    late.text("a", (0, 0));
    for mut doc in [early, late] {
        let step = doc.stop();
        assert!(step.render);
        assert_eq!(step.notice, Some(Notice::Conflict));
        assert_eq!(doc.draft(), Some("a"));
        // What is typed after that joins it. It is said once.
        assert_eq!(doc.text("b", (0, 0)).notice, None);
        doc.stop();
        assert_eq!(doc.draft(), Some("ab"));
        // The user starts the worker again. The text still waits for them.
        assert!(edits(&doc.resume()).is_empty());
        assert_eq!(doc.draft(), Some("ab"));
    }
}

#[test]
fn a_restart_does_not_end_the_search_for_the_first_paragraph() {
    // Two tables, and the worker stops while the second one is asked about.
    let mut doc = RichDocument::new();
    doc.enter();
    doc.text("a", (0, 0));
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    assert_eq!(locates(&step), [point(1, 0)]);
    doc.suspend();
    assert_eq!(locates(&doc.resume()), [point(1, 0)]);
    let step = locate_failed(&mut doc, WebErrorCode::Unsupported);
    assert_eq!(locates(&step), [point(2, 0)]);
    let step = located(&mut doc, caret(2, 0, "Text"));
    assert_eq!(edits(&step), [text(2, 0, 0, "a")]);
}

/// A press or an arrow the worker never answered is done again after the restart, and what was
/// typed behind it goes there, not to the old caret.
#[test]
fn a_press_or_an_arrow_lost_in_a_restart_is_done_again() {
    for pressed in [true, false] {
        let mut doc = placed(5, 1, 2, "ab");
        let step = if pressed {
            doc.press(HERE, Unit::Letter, Reach::New, (2, 2))
        } else {
            doc.go(Motion::Down, false, (2, 2))
        };
        let asked = asks(&step);
        assert_eq!(asked.len(), 1);
        doc.text("x", (2, 2));
        doc.suspend();
        assert_eq!(locates(&doc.resume()), [point(1, 2)]);
        let step = located(&mut doc, caret(1, 2, "ab"));
        assert!(edits(&step).is_empty(), "not at the old caret");
        assert_eq!(asks(&step), asked);
        // Lost once more, it still comes first.
        doc.suspend();
        doc.resume();
        let step = located(&mut doc, caret(1, 2, "ab"));
        assert_eq!(asks(&step), asked);
        let step = located(&mut doc, caret(4, 1, "cd"));
        assert_eq!(edits(&step), [text(4, 1, 1, "x")]);
    }
    // One that was answered is not done again.
    let mut doc = placed(5, 1, 2, "ab");
    doc.press(HERE, Unit::Letter, Reach::New, (2, 2));
    located(&mut doc, caret(4, 1, "cd"));
    doc.suspend();
    assert_eq!(locates(&doc.resume()), [point(4, 1)]);
    assert!(asks(&located(&mut doc, caret(4, 1, "cd"))).is_empty());
}

/// Letters, then a composed word, and the worker stops during that word, all before the first
/// caret.
#[test]
fn a_word_composed_over_a_restart_before_the_first_caret_goes_behind_the_letters() {
    for ends_first in [true, false] {
        let mut doc = pressed(HERE);
        doc.input("a ", (2, 2));
        doc.composition_start();
        doc.input(COMPOSED, (3, 3));
        assert_eq!(doc.suspend().notice, None);
        let step = if ends_first {
            let step = doc.composition_end(COMPOSED, (3, 3));
            assert!(step.intents.is_empty() && step.notice.is_none());
            doc.resume()
        } else {
            assert!(doc.resume().intents.is_empty(), "the word is not done");
            doc.composition_end(COMPOSED, (3, 3))
        };
        assert!(matches!(asks(&step)[..], [CaretAsk::Hit { .. }]));
        assert!(doc.draft().is_none() && doc.is_loose());
        let step = located(&mut doc, caret(1, 3, "abc"));
        assert_eq!(edits(&step), [text(1, 3, 3, &format!("a {COMPOSED}"))]);
    }
    // The worker does not come back: both are shown.
    let mut doc = pressed(HERE);
    doc.input("a ", (2, 2));
    doc.composition_start();
    doc.stop();
    doc.composition_end(COMPOSED, (3, 3));
    assert_eq!(doc.draft(), Some(format!("a {COMPOSED}").as_str()));
}

#[test]
fn what_was_taken_back_is_not_in_the_text_for_review() {
    let typed = |doc: &mut RichDocument| {
        doc.text("a", (0, 0));
        doc.text("b", (0, 0));
        doc.key(Key::Backspace, (0, 0));
        doc.text("c", (0, 0));
    };
    let mut nowhere = pressed(HERE);
    typed(&mut nowhere);
    locate_failed(&mut nowhere, WebErrorCode::Unsupported);
    let mut stopped = pressed(HERE);
    typed(&mut stopped);
    stopped.stop();
    for doc in [nowhere, stopped] {
        assert_eq!(doc.draft(), Some("ac"));
    }
}

/// The letters behind the one that took the place of a selection are told to be the same
/// word, so that undo takes all of it back at once.
#[test]
fn a_word_typed_over_a_selection_goes_on() {
    let picked = || {
        let mut doc = placed(3, 1, 0, "one two");
        doc.selected((4, 7));
        doc
    };
    // With another letter, with the one it began with, and with the one it ended with.
    for (letter, first) in [
        ("x", text(1, 4, 7, "x")),
        ("t", text(1, 5, 7, "")),
        ("o", text(1, 4, 6, "")),
    ] {
        let mut doc = picked();
        assert_eq!(edits(&doc.input(&format!("one {letter}"), (5, 5))), [first]);
        let step = doc.input(&format!("one {letter}y"), (6, 6));
        assert_eq!(edits(&step), [typed(1, 5, "y")]);
        let step = doc.input(&format!("one {letter}y "), (7, 7));
        assert_eq!(edits(&step), [typed(1, 6, " ")]);
        // The next word is a step of its own.
        let step = doc.input(&format!("one {letter}y z"), (8, 8));
        assert_eq!(edits(&step), [text(1, 7, 7, "z")]);
    }
    // After a pause, elsewhere, after a deletion or after a text that was pasted it does not.
    let mut doc = picked();
    doc.tick(1);
    doc.input("one x", (5, 5));
    doc.tick(2 + RUN_PAUSE_MS);
    let step = doc.input("one xy", (6, 6));
    assert_eq!(edits(&step), [text(1, 5, 5, "y")]);
    let mut doc = picked();
    doc.input("one x", (5, 5));
    let step = doc.input("yone x", (1, 1));
    assert_eq!(edits(&step), [text(1, 0, 0, "y")]);
    let mut doc = picked();
    // The browser deletes it, and says so.
    assert!(!doc.key(Key::Delete, (4, 7)).handled);
    let step = doc.input("one ", (4, 4));
    assert_eq!(edits(&step), [text(1, 4, 7, "")]);
    let step = doc.input("one y", (5, 5));
    assert_eq!(edits(&step), [text(1, 4, 4, "y")]);
    let mut doc = picked();
    doc.text("pasted", (4, 7));
    let step = doc.input("one pastedy", (11, 11));
    assert_eq!(edits(&step), [text(1, 10, 10, "y")]);

    // What was composed there is typed too.
    let mut doc = picked();
    doc.composition_start();
    let step = doc.composition_end("one \u{62A}\u{628}", (6, 6));
    assert_eq!(edits(&step), [text(1, 4, 7, "\u{62A}\u{628}")]);
    let step = doc.input("one \u{62A}\u{628}\u{62A}", (7, 7));
    assert_eq!(edits(&step), [typed(1, 8, "\u{62A}")]);
}

/// Over several paragraphs only the engine knows where the letter ended. What is typed
/// meanwhile waits, and is the same word.
#[test]
fn a_word_typed_over_several_paragraphs_goes_on() {
    for (letter, rest) in [("a", "bc"), ("\u{62A}", "\u{628}\u{62A}")] {
        let end = 4 + letter.len() as u32;
        let mut doc = across();
        let step = doc.text(letter, (0, 3));
        assert_eq!(edits(&step), [span((1, 4), (3, 3), letter)]);
        for next in rest.chars() {
            assert!(doc.text(&next.to_string(), (0, 3)).intents.is_empty());
        }
        doc.advanced(true);
        let step = located(&mut doc, caret(1, end, &format!("Seco{letter}rth")));
        assert_eq!(edits(&step), [typed(1, end, rest)]);
    }
    // A key that moves the caret ends the word.
    let mut doc = across();
    doc.text("a", (0, 3));
    doc.go(Motion::Left, false, (0, 3));
    doc.text("b", (0, 3));
    doc.advanced(true);
    located(&mut doc, caret(1, 5, "Secoarth"));
    let step = located(&mut doc, caret(1, 4, "Secoarth"));
    assert_eq!(edits(&step), [text(1, 4, 4, "b")]);
}

/// Before the engine has opened the document everything waits for it, in its order: a press,
/// what is typed there, and what was typed before the press.
#[test]
fn what_is_done_before_the_document_is_open_is_done_once_it_is() {
    for (before, behind) in [("a", "b"), ("\u{62A}", "\u{628}")] {
        let mut doc = RichDocument::new();
        doc.suspend();
        assert!(!doc.is_early());
        assert!(doc.enter().intents.is_empty());
        assert!(doc.input(before, (1, 1)).intents.is_empty());
        assert!(doc
            .press(HERE, Unit::Letter, Reach::New, (0, 0))
            .intents
            .is_empty());
        assert!(doc.input(behind, (1, 1)).intents.is_empty());
        assert!(doc.key(Key::Enter, (0, 0)).intents.is_empty());
        assert!(doc.is_early() && doc.is_loose() && doc.is_busy());
        assert!(doc.surface().is_none() && doc.draft().is_none());

        // The text typed first goes to the start, where the caret of a new document is.
        assert_eq!(locates(&doc.resume()), [point(0, 0)]);
        let step = located(&mut doc, caret(0, 0, "First"));
        assert_eq!(edits(&step), [text(0, 0, 0, before)]);
        assert!(asks(&step).is_empty(), "the press waits for it");
        let step = doc.advanced(true);
        assert!(matches!(asks(&step)[..], [CaretAsk::Hit { point, .. }] if point == HERE));
        let step = located(&mut doc, caret(2, 3, "Third"));
        let split = Command::Doc(DocEdit::Split {
            block: 2,
            offset: 3 + behind.len() as u32,
        });
        assert_eq!(edits(&step), [text(2, 3, 3, behind), split]);
        assert!(doc.draft().is_none());
    }
}

/// It turns out to be only read, or does not open: what was typed is shown, once. The next
/// document has nothing of it.
#[test]
fn what_was_typed_for_a_document_that_is_only_read_is_kept_for_review() {
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.press(HERE, Unit::Letter, Reach::New, (0, 0));
    assert!(doc.is_early() && !doc.is_loose(), "a press is no text");
    doc.input("one ", (4, 4));
    doc.composition_start();
    assert!(doc.composition_end(COMPOSED, (3, 3)).intents.is_empty());
    let step = doc.unopened();
    assert!(step.intents.is_empty() && step.render && step.notice.is_none());
    assert_eq!(doc.draft(), Some(format!("one {COMPOSED}").as_str()));
    assert!(!doc.is_early(), "it is told once");
    doc.reset();
    assert!(doc.draft().is_none() && !doc.is_loose() && !doc.is_early());
}

/// What waits is bounded. Letters go on with the last ones, and anything else that has no room
/// is said.
#[test]
fn what_has_no_room_to_wait_is_said() {
    let mut doc = RichDocument::new();
    doc.suspend();
    let mut keys = 0;
    let full = loop {
        let step = doc.key(Key::Enter, (0, 0));
        keys += 1;
        if step.notice.is_some() {
            break step;
        }
        assert!(keys < 10_000, "it is bounded");
    };
    assert_eq!(full.notice, Some(Notice::Full));
    assert_eq!(doc.draft(), None);
    // A letter behind a key has no letters to go on with. It is shown.
    assert_eq!(doc.text("a", (0, 0)).notice, Some(Notice::Untaken));
    assert_eq!(doc.draft(), Some("a"));

    let mut doc = RichDocument::new();
    doc.suspend();
    for _ in 0..keys + 10 {
        assert_eq!(doc.text("a", (0, 0)).notice, None, "no letter is lost");
    }
    assert_eq!(doc.draft(), None);
}

/// A word composed while something waits is still typed: the letters behind it go on with it.
#[test]
fn a_word_composed_while_something_waits_goes_on() {
    let word = chosen(point(1, 4), caret(1, 7, "one two"), 0);
    let compose = |doc: &mut RichDocument, value: &str| {
        doc.composition_start();
        assert!(doc.composition_end(value, (3, 3)).intents.is_empty());
    };
    // The place of the press is not known yet.
    let mut doc = placed(3, 1, 0, "one two");
    doc.press(HERE, Unit::Word, Reach::New, (0, 0));
    compose(&mut doc, &format!("{COMPOSED}one two"));
    doc.text("\u{62A}", (0, 0));
    let step = doc.viewed(doc.asked(), word.clone());
    assert_eq!(
        edits(&step),
        [text(1, 4, 7, COMPOSED), typed(1, 10, "\u{62A}")]
    );

    // Nor is there a document: then all of it goes in at once.
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.press(HERE, Unit::Word, Reach::New, (0, 0));
    compose(&mut doc, COMPOSED);
    doc.text("\u{62A}", (0, 0));
    assert!(matches!(asks(&doc.resume())[..], [CaretAsk::Hit { .. }]));
    let step = doc.viewed(doc.asked(), word.clone());
    let all = format!("{COMPOSED}\u{62A}");
    assert_eq!(edits(&step), [text(1, 4, 7, &all)]);
    assert_eq!(
        edits(&doc.text("\u{628}", (8, 8))),
        [typed(1, 12, "\u{628}")]
    );

    // What was pasted there is no word that goes on.
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.press(HERE, Unit::Word, Reach::New, (0, 0));
    doc.text("pasted", (0, 0));
    doc.resume();
    let step = doc.viewed(doc.asked(), word);
    assert_eq!(edits(&step), [text(1, 4, 7, "pasted")]);
    assert_eq!(edits(&doc.text("y", (10, 10))), [text(1, 10, 10, "y")]);
}

/// A letter typed in front of the same letter goes in where the caret was, and not behind the
/// other one. So a word typed over one in a sentence goes on with the space typed behind it.
#[test]
fn a_letter_typed_in_front_of_the_same_one_is_before_the_caret() {
    for word in ["ab", "\u{62A}\u{628}"] {
        let mut doc = placed(3, 1, 0, "one two");
        doc.selected((0, 3));
        let mut typed_so_far = String::new();
        for (index, letter) in word.chars().enumerate() {
            let at = typed_so_far.len() as u32;
            typed_so_far.push(letter);
            let units = index as u32 + 1;
            let step = doc.input(&format!("{typed_so_far} two"), (units, units));
            let letter = letter.to_string();
            let wanted = if index == 0 {
                text(1, 0, 3, &letter)
            } else {
                typed(1, at, &letter)
            };
            assert_eq!(edits(&step), [wanted]);
        }
        let at = word.len() as u32;
        let step = doc.input(&format!("{word}  two"), (3, 3));
        assert_eq!(edits(&step), [typed(1, at, " ")]);
        assert_eq!(doc.wanted(), Some(point(1, at + 1)));
    }
    // Behind it, it is behind it.
    let mut doc = placed(3, 1, 2, "all");
    let step = doc.input("alll", (3, 3));
    assert_eq!(edits(&step), [text(1, 2, 2, "l")]);
    let mut doc = placed(3, 1, 3, "all");
    let step = doc.input("alll", (4, 4));
    assert_eq!(edits(&step), [text(1, 3, 3, "l")]);
}

/// The document turns out to be only read while a word is composed. The word is kept once, also
/// when the browser tells of its end afterwards, in whatever order.
#[test]
fn a_word_whose_end_is_told_late_is_kept_once() {
    let units = COMPOSED.encode_utf16().count() as u32;
    let at = (units, units);
    type Late = fn(&mut RichDocument, (u32, u32)) -> [Step; 2];
    let orders: [Late; 2] = [
        |doc, at| [doc.composition_end(COMPOSED, at), doc.input(COMPOSED, at)],
        |doc, at| [doc.input(COMPOSED, at), doc.composition_end(COMPOSED, at)],
    ];
    for late in orders {
        let mut doc = RichDocument::new();
        doc.suspend();
        doc.composition_start();
        doc.blur(COMPOSED, at);
        doc.unopened();
        assert_eq!(doc.draft(), Some(COMPOSED));
        for step in late(&mut doc, at) {
            assert!(step.intents.is_empty() && step.notice.is_none());
        }
        assert_eq!(doc.draft(), Some(COMPOSED));
        // A new word is a new one, also the same again.
        doc.composition_start();
        doc.composition_end(COMPOSED, at);
        assert_eq!(doc.draft(), Some(COMPOSED.repeat(2).as_str()));
    }
}

/// The browser puts a space behind the word before it tells of its end. Only the space is new.
/// A word that is another one by then is kept beside the first: nothing is lost.
#[test]
fn a_word_that_is_told_late_and_longer_is_kept_once_with_the_rest() {
    let late = |values: [&str; 2]| {
        let mut doc = RichDocument::new();
        doc.suspend();
        doc.composition_start();
        doc.blur("word", (4, 4));
        doc.unopened();
        let end = |value: &str| (value.len() as u32, value.len() as u32);
        doc.composition_end(values[0], end(values[0]));
        doc.input(values[1], end(values[1]));
        doc.draft().unwrap().to_owned()
    };
    assert_eq!(late(["word ", "word "]), "word ");
    assert_eq!(late(["word", "word "]), "word ");
    // The plain word may be told last, and longer once more.
    assert_eq!(late(["word ", "word"]), "word ");
    assert_eq!(late(["word  ", "word "]), "word  ");
    let other = late(["ward", "ward"]);
    assert!(
        other.starts_with("word") && other.contains("ward"),
        "{other}"
    );
}

/// After the kept word was dropped, a space behind it is nothing to ask about. More text is.
#[test]
fn a_late_space_alone_does_not_bring_a_dropped_word_back() {
    let mut doc = RichDocument::new();
    doc.suspend();
    doc.composition_start();
    doc.blur("word", (4, 4));
    doc.unopened();
    doc.discard_draft();
    for value in ["word", "word ", "word"] {
        let end = value.len() as u32;
        doc.composition_end(value, (end, end));
        doc.input(value, (end, end));
        assert_eq!(doc.draft(), None, "{value:?}");
    }
    doc.input("word more", (9, 9));
    assert_eq!(doc.draft(), Some("more"));
}

/// Zooming with the browser is no keyboard, also with one that is there.
#[test]
fn only_a_keyboard_or_a_turn_changes_the_room_there_is() {
    for scale in [1.0, 1.37, 2.0, 5.0] {
        let height = (780.0_f64 / scale).round();
        assert!(!semantics::is_other_room(780.0, height * scale), "{scale}");
        let keys = (450.0_f64 / scale).round();
        assert!(semantics::is_other_room(780.0, keys * scale), "{scale}");
    }
    assert!(semantics::is_other_room(780.0, 390.0));
}

/// The keys of a phone lie over the page: only what is above them counts as seen.
#[test]
fn the_part_of_the_page_above_the_keys_of_a_phone_is_what_is_seen() {
    // Nothing covers it: the window ends below the page.
    assert_eq!(semantics::seen_height(560, 100.0, 800.0), 560);
    assert_eq!(semantics::seen_height(560, 100.0, 660.0), 560);
    // Half of it is covered, also by parts of a pixel.
    assert_eq!(semantics::seen_height(560, 100.0, 380.5), 280);
    // Next to nothing or nothing is left: one line has room.
    assert_eq!(semantics::seen_height(560, 100.0, 90.0), 40);
    assert_eq!(semantics::seen_height(20, 100.0, 90.0), 20);
    // The caret goes above them.
    let caret = [100, 400, 1, 20];
    assert_eq!(semantics::scroll_into_view(caret, 0, 560), None);
    assert_eq!(semantics::scroll_into_view(caret, 0, 280), Some(164));
}

/// A page of Letter paper with margins of an inch.
const LETTER: [u32; 4] = [816, 96, 720, 816 * 1056];

/// On a phone whole lines are in view. The margins go out of view before letters get smaller
/// than needed, and a page that has room is shown as on a computer.
#[test]
fn a_page_opens_fitted_to_a_narrow_view() {
    for width in [353.0, 382.0, 600.0, 750.0, 815.0] {
        let fit = Fit::new(LETTER, width);
        assert!(fit.is_narrow() && !fit.moved, "{width}: {fit:?}");
        let [left, right] = fit.seen();
        assert!(left >= 0.0 && right <= 816.001, "{width}: {fit:?}");
        assert!(left <= 96.0 && right >= 720.0, "{width}: {fit:?}");
        assert!(
            fit.zoom >= width / 816.0 && fit.zoom <= 1.0,
            "{width}: {fit:?}"
        );
    }
    // At 360 pixels nothing is left of the margins but a little room.
    let phone = Fit::new(LETTER, 353.0);
    assert!((phone.zoom - 337.0 / 624.0).abs() < 1e-9, "{phone:?}");
    // Where all of the page can be read, all of it is in view.
    assert_eq!(Fit::new(LETTER, 750.0).seen(), [0.0, 816.0]);
    // A page that has room, an engine without pages, and a view that is not laid out.
    for (across, width) in [(LETTER, 816.0), ([0; 4], 353.0), (LETTER, 0.0)] {
        assert_eq!(Fit::new(across, width), Fit::default());
    }
    // Margins that make no sense break nothing.
    for across in [
        [816, 700, 700, 0],
        [816, 900, 100, 1],
        [816, 0, 2000, 9],
        [u32::MAX; 4],
    ] {
        let fit = Fit::new(across, 353.0);
        assert!(
            fit.zoom > 0.0 && fit.zoom <= 1.0 && fit.left >= 0.0,
            "{fit:?}"
        );
    }
}

/// What is under two fingers stays under them, and there is a way back.
#[test]
fn two_fingers_make_the_page_larger_around_them() {
    let fitted = Fit::new(LETTER, 382.0);
    let place =
        |fit: Fit, top: f64, at: [f64; 2]| [fit.left + at[0] / fit.zoom, top + at[1] / fit.zoom];
    let (from, to) = ([150.0, 200.0], [190.0, 260.0]);
    let (larger, top) = fitted.pinch(2.0, from, to, 500.0);
    assert!(larger.moved && (larger.zoom - fitted.zoom * 2.0).abs() < 1e-9);
    let (before, after) = (place(fitted, 500.0, from), place(larger, top, to));
    assert!((before[0] - after[0]).abs() < 1e-6 && (before[1] - after[1]).abs() < 1e-6);
    // It ends at the edges of the page and at the largest size.
    assert_eq!(larger.pan(-9999.0).left, 0.0);
    let end = larger.pan(9999.0).seen()[1];
    assert!((end - 816.0).abs() < 1e-6, "{end}");
    assert!(fitted.pinch(100.0, from, from, 0.0).0.zoom <= 3.0);
    // Closed again it is fitted as it was, also when it was moved aside meanwhile.
    assert_eq!(larger.pan(50.0).pinch(0.1, from, from, top).0, fitted);
    assert_eq!(larger.fitted(), fitted);
    // The fitted page does not go aside under a finger.
    assert_eq!(fitted.pan(40.0), fitted);
}

/// The button enlarges around the caret. Without one the top line stays, and the side is in
/// view where the lines begin.
#[test]
fn the_button_makes_the_page_larger_around_the_caret_or_where_lines_begin() {
    let fitted = Fit::new(LETTER, 382.0);
    for at in [[8.0, 0.0], [150.0, 200.0], [370.0, 500.0]] {
        let (larger, top) = fitted.larger(at, 300.0);
        assert_eq!((larger.zoom, larger.moved), (1.0, true));
        let x = fitted.left + at[0] / fitted.zoom;
        let y = 300.0 + at[1] / fitted.zoom;
        let at = [(x - larger.left) * larger.zoom, at[1]];
        assert!((x - fitted.left - at[0] / fitted.zoom).abs() < 1e-6);
        assert!(((y - top) * larger.zoom - at[1]).abs() < 1e-6);
        // And back around it: all is where it was.
        let (back, top) = larger.pinch(0.0, at, at, top);
        assert_eq!(back, fitted);
        assert!((top - 300.0).abs() < 1e-6, "{top}");
    }
    for width in [353.0, 382.0, 600.0, 800.0] {
        let fitted = Fit::new(LETTER, width);
        for (rtl, start) in [(false, 96.0), (true, 720.0)] {
            let larger = fitted.larger_aside(rtl, None);
            assert!(larger.moved && larger.zoom >= 1.0 && larger.zoom > fitted.zoom * 1.4);
            let edge = larger.seen()[usize::from(rtl)];
            let room = (start - edge).abs() * larger.zoom;
            assert!((room - 8.0).abs() < 1e-6, "{width} {rtl}: {larger:?}");
            assert_eq!(larger.fitted(), fitted);
            assert_eq!(larger.refit(LETTER, width), larger);
        }
    }
}

/// Pages of different width in one document: the text in view says where its lines begin.
#[test]
fn the_page_gets_larger_where_the_lines_of_its_own_text_begin() {
    // The widest is Tabloid on its side. Arabic text on A4 ends at 698.
    let fitted = Fit::new([1632, 96, 1536, 1632 * 1056], 390.0);
    let edge = |rtl: bool, lines| fitted.larger_aside(rtl, Some(lines)).seen()[usize::from(rtl)];
    assert_eq!(edge(true, [698.0, 96.0]), 706.0);
    assert_eq!(edge(true, [1536.0, 96.0]), 1544.0);
    assert_eq!(edge(false, [96.0, 698.0]), 88.0);
    // On Letter most of the line would be out of view, though its start is not.
    let fitted = Fit::new(LETTER, 382.0);
    let edge = |rtl: bool, lines| fitted.larger_aside(rtl, Some(lines)).seen()[usize::from(rtl)];
    assert_eq!(edge(true, [500.0, 96.0]), 508.0);
    // Text before the others is not cut off.
    assert_eq!(edge(false, [60.0, 720.0]), 52.0);
    // A title in the middle that is in view, a first line set in, and an empty line.
    for lines in [[300.0, 460.0], [144.0, 720.0], [96.0, 97.0]] {
        assert_eq!(edge(false, lines), 88.0, "{lines:?}");
    }
    assert_eq!(edge(true, [516.0, 356.0]), 728.0);
}

#[test]
fn the_caret_comes_into_view_across_and_a_turned_phone_keeps_what_was_chosen() {
    let fitted = Fit::new(LETTER, 382.0);
    // Both ends of a line are in view, so nothing moves.
    for x in [96.0, 400.0, 720.0] {
        assert_eq!(fitted.show(x), fitted);
    }
    let (larger, _) = fitted.larger([191.0, 0.0], 0.0);
    for x in [96.0, 720.0] {
        let shown = larger.show(x);
        let [left, right] = shown.seen();
        assert!(left < x && x < right, "{x}: {shown:?}");
        assert_eq!(shown.zoom, larger.zoom);
        // Measured again in the same view it stays there.
        assert_eq!(shown.refit(LETTER, 382.0), shown);
    }
    assert_eq!(fitted.refit(LETTER, 764.0), Fit::new(LETTER, 764.0));
    let turned = larger.show(720.0).refit(LETTER, 764.0);
    assert!(turned.moved && turned.zoom == 1.0 && turned.seen()[1] <= 816.001);
    assert_eq!(turned.fitted(), Fit::new(LETTER, 764.0));
    // Wide enough for the page, and with another document.
    assert_eq!(larger.refit(LETTER, 827.0), Fit::default());
    assert_eq!(larger.refit([0; 4], 382.0), Fit::default());
}

/// The engine keeps 32 MiB of drawn pages and draws none of more than 16 million pixels or
/// 8192 along a side. No paper is asked for at a larger scale than that.
#[test]
fn a_page_is_asked_for_no_larger_than_the_engine_keeps() {
    for (w, h) in [
        (816.0, 1056.0),
        (793.7, 1122.5),
        (816.0, 1344.0),
        (1056.0, 1632.0),
        (1122.5, 1587.4),
        (2112.0, 2112.0),
        (96.0, 2112.0),
    ] {
        let pixels = f64::ceil(w) * f64::ceil(h);
        let scale = most_scale([w as u32, 0, w as u32, pixels as u32]);
        let (across, down) = ((w * scale).ceil(), (h * scale).ceil());
        assert!(across * down * 4.0 <= 32.0 * 1024.0 * 1024.0, "{w} by {h}");
        assert!(across.max(down) <= 8192.0, "{w} by {h}");
    }
    // Ordinary paper is as sharp as a phone with three pixels for one, up to its own size.
    assert!(most_scale(LETTER) >= 3.0);
    assert!(most_scale([0; 4]) > 1.0);
}

/// The scale the engine can draw a page at bounds the pixels of a fitted page, also below one
/// for each pixel of the screen, and the picture keeps its shape.
#[test]
fn a_fitted_page_has_no_more_pixels_than_its_scale_allows() {
    use maktab_web::compositor::{at_most, surface_size, MAX_SURFACE_PX};
    let css = (390, 640);
    let surface = surface_size(css, 3.0);
    assert_eq!(surface, (1170, 1920, 3.0));
    assert_eq!(at_most(css, surface, 3.8), surface, "there is room");
    assert_eq!(at_most(css, surface, 2.0), (780, 1280, 2.0));
    assert_eq!(at_most(css, surface, 0.5), (195, 320, 0.5));
    // A canvas that gave way already gives way further, and never grows again.
    let css = (3800, 2050);
    let surface = surface_size(css, 2.0);
    assert!(surface.2 < 2.0);
    for most in [0.3, 0.75, surface.2 - 1e-9, surface.2, 2.0] {
        let (w, h, ratio) = at_most(css, surface, most);
        assert_eq!(ratio, most.min(surface.2));
        assert!(w <= surface.0 && h <= surface.1 && w * h <= MAX_SURFACE_PX);
        for (px, css) in [(w, css.0), (h, css.1)] {
            assert!((f64::from(px) - f64::from(css) * ratio).abs() <= 1.0);
        }
    }
}

/// A button of the toolbar sets every selected paragraph in one edit, which undo selects them
/// for again. The engine says where they are then, and what is typed meanwhile waits for it.
#[test]
fn paragraphs_are_set_in_one_edit_and_a_list_goes_when_all_are_in_it() {
    use ParagraphFormat::{Bullets, Heading1, NoList, Numbers};
    let look = |any: &[ParagraphFormat], all: &[ParagraphFormat]| {
        let bits = |of: &[ParagraphFormat]| of.iter().fold(0, |bits, one| bits | one.bit());
        Some(ParagraphLook {
            any: bits(any),
            all: bits(all),
        })
    };
    let select = across().surface().unwrap().select;
    assert_eq!(across().paragraph_look(), ParagraphLook::default());
    for (known, key, sent_as) in [
        (None, Heading1, Heading1),
        (look(&[Bullets], &[]), Bullets, Bullets),
        (look(&[Bullets], &[Bullets]), Numbers, Numbers),
        (look(&[Numbers], &[Numbers]), Numbers, NoList),
        (look(&[Heading1], &[Heading1]), Heading1, Heading1),
    ] {
        let mut doc = across();
        let answer = CaretView {
            look: known,
            ..chosen(point(1, 4), caret(3, 3, "Fourth"), 0)
        };
        doc.select_all(select);
        doc.viewed(doc.asked(), answer.clone());
        assert_eq!(doc.paragraph_look(), known.unwrap_or_default());
        let step = doc.key(Key::Paragraph(key), select);
        assert_eq!(step.notice, Some(Notice::Paragraph(sent_as)));
        let [Command::Over(selection, edit)] = &sent(&step)[..] else {
            panic!("{step:?}");
        };
        assert_eq!(
            (selection.anchor, selection.focus),
            (point(1, 4), point(3, 3))
        );
        assert_eq!(
            **edit,
            Command::Span(SpanEdit {
                from: (1, 4),
                to: (3, 3),
                change: SpanChange::Paragraph(sent_as),
            })
        );
        assert!(doc.text("x", select).intents.is_empty(), "it waits");
        let step = doc.advanced(true);
        assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
        let step = doc.viewed(doc.asked(), answer);
        assert_eq!(edits(&step).len(), 1, "and goes in now");
    }

    // At a caret it is the paragraph the caret is in, also in a cell.
    let mut doc = placed(3, 1, 2, "text");
    let step = doc.key(Key::Paragraph(Heading1), (2, 2));
    assert_eq!(
        sent(&step),
        [Command::Span(SpanEdit {
            from: (1, 2),
            to: (1, 2),
            change: SpanChange::Paragraph(Heading1),
        })]
    );
}

/// What cannot be set is said in words of its own, and the text is read again.
#[test]
fn paragraphs_that_cannot_be_set_say_so() {
    let mut doc = across();
    let step = doc.key(Key::Paragraph(ParagraphFormat::Bullets), (0, 3));
    let step = doc.rejected(WebErrorCode::Unsupported, &sent(&step));
    assert_eq!(step.notice, Some(Notice::Unset));
    assert_eq!(asks(&step).len(), 1);
    located(&mut doc, caret(3, 3, "Fourth"));
    // The next refusal is not about paragraphs.
    let step = doc.key(Key::Clear, (0, 3));
    let step = doc.rejected(WebErrorCode::Unsupported, &sent(&step));
    assert_eq!(step.notice, Some(Notice::Rejected));
    for locale in [Locale::En, Locale::Ar] {
        let strings = LocaleStrings::load(locale);
        let said = |notice| semantics::notice_text(notice, &strings, locale);
        assert_eq!(
            said(Notice::Paragraph(ParagraphFormat::Heading2)),
            Some(strings.rich_heading2.clone())
        );
        assert_eq!(said(Notice::Unset), None, "it is shown");
    }
}

/// A paragraph made a list item with the caret behind its second letter, and a letter typed
/// behind that. The bullet takes four bytes, which only the engine knows.
fn listed() -> RichDocument {
    let mut doc = placed(3, 1, 2, "text");
    let step = doc.key(Key::Paragraph(ParagraphFormat::Bullets), (2, 2));
    assert_eq!(sent(&step).len(), 1);
    assert!(doc.text("x", (2, 2)).intents.is_empty(), "it waits");
    doc
}

fn item() -> Caret {
    caret(1, 6, "\u{2022} text")
}

/// The worker stops after the edit is in and before it said where the caret is. The next one is
/// asked the same, as often as it takes, and what waits goes in there.
#[test]
fn a_letter_behind_a_new_list_item_goes_in_there_also_after_a_restart() {
    let mut doc = listed();
    let asked = asks(&doc.advanced(true));
    assert!(matches!(asked[..], [CaretAsk::Changed(at)] if (at.block, at.byte) == (1, 2)));
    for _ in 0..2 {
        doc.suspend();
        assert_eq!(asks(&doc.resume()), asked);
    }
    assert_eq!(
        edits(&located(&mut doc, item())),
        [text(1, 6, 6, "x")],
        "behind the letter it was typed behind"
    );

    // Joined to the paragraph before it, the caret is where the two meet.
    let mut doc = placed(3, 1, 0, "text");
    doc.key(Key::Backspace, (0, 0));
    doc.advanced(true);
    doc.suspend();
    doc.resume();
    let step = located(&mut doc, caret(0, 9, "Firsttext"));
    assert_eq!(locates(&step), [point(0, 5)]);
}

/// The worker stops before the edit is in. What the engine says last is about another edit
/// then, so it is asked only once this one was sent again, and never if it was dropped.
#[test]
fn a_letter_behind_an_edit_that_was_lost_waits_for_what_becomes_of_it() {
    for sent_again in [true, false] {
        let mut doc = listed();
        doc.block(true, false);
        doc.suspend();
        let step = doc.resume();
        assert!(matches!(asks(&step)[..], [CaretAsk::Show(_)]));
        let step = located(&mut doc, caret(1, 2, "text"));
        assert!(step.intents.is_empty(), "nothing goes in yet");
        if sent_again {
            doc.block(false, true);
        }
        let step = doc.block(false, false);
        assert_eq!(locates(&step), [point(1, 2)]);
        let changed = matches!(asks(&step)[..], [CaretAsk::Changed(_)]);
        assert_eq!(changed, sent_again);
        let (answer, at) = if sent_again {
            let step = doc.advanced(true);
            assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
            (item(), 6)
        } else {
            (caret(1, 2, "text"), 2)
        };
        assert_eq!(
            edits(&located(&mut doc, answer)),
            [text(1, at, at, "x")],
            "sent again: {sent_again}"
        );
    }

    // Sent again by itself, with nothing to decide. An answer from before it is in is late.
    let mut doc = listed();
    doc.suspend();
    doc.resume();
    let early = doc.asked();
    let step = doc.advanced(true);
    assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
    let step = doc.viewed(early, view(caret(1, 2, "\u{2022} text")));
    assert!(step.intents.is_empty());
    assert_eq!(edits(&located(&mut doc, item())), [text(1, 6, 6, "x")]);
}

/// What was selected still is after a restart, so what is typed takes its place.
#[test]
fn a_selection_is_still_there_after_a_restart() {
    let mut doc = across();
    let select = doc.surface().unwrap().select;
    doc.suspend();
    doc.text("x", select);
    let step = doc.resume();
    let [CaretAsk::Show(selection)] = &asks(&step)[..] else {
        panic!("{step:?}");
    };
    let ends = [selection.anchor, selection.focus].map(|at| (at.block, at.byte));
    assert_eq!(ends, [(1, 4), (3, 3)]);
    let answer = chosen(point(1, 4), caret(3, 3, "Fourth"), 0);
    let step = doc.viewed(doc.asked(), answer);
    assert_eq!(
        edits(&step),
        [Command::Span(SpanEdit {
            from: (1, 4),
            to: (3, 3),
            change: SpanChange::Replace("x".to_owned()),
        })]
    );
}

/// The question for a selection, from where to where it was selected.
fn shown(step: &Step) -> [(u32, u32); 2] {
    let [CaretAsk::Show(selection)] = &asks(step)[..] else {
        panic!("{step:?}");
    };
    [selection.anchor, selection.focus].map(|at| (at.block, at.byte))
}

/// Several paragraphs are selected and made a list, and a letter is typed before the engine has
/// said anything about that.
fn listed_across() -> (RichDocument, Vec<Command>) {
    let mut doc = across();
    let select = doc.surface().unwrap().select;
    let lost = sent(&doc.key(Key::Paragraph(ParagraphFormat::Bullets), select));
    assert_eq!(lost.len(), 1);
    assert!(doc.text("x", select).intents.is_empty(), "it waits");
    (doc, lost)
}

/// The worker stops before it has made the list. Whether that is dropped then or done again,
/// what was typed behind it takes the place of all that was selected.
#[test]
fn a_letter_replaces_the_whole_selection_also_when_what_was_set_on_it_is_lost() {
    let ends = [(1, 4), (3, 3)];
    let plain = || chosen(point(1, 4), caret(3, 3, "Fourth"), 0);
    let items = || chosen(point(1, 8), caret(3, 7, "\u{2022} Fourth"), 0);
    for sent_again in [true, false] {
        for blocked_first in [true, false] {
            let (mut doc, _) = listed_across();
            if blocked_first {
                doc.block(true, false);
                doc.suspend();
            } else {
                doc.suspend();
                doc.block(true, false);
            }
            // Another worker that stops at once changes nothing about it.
            doc.resume();
            doc.suspend();
            assert_eq!(shown(&doc.resume()), ends);
            let step = doc.viewed(doc.asked(), plain());
            assert!(step.intents.is_empty(), "nothing goes in yet");
            if sent_again {
                doc.block(false, true);
            }
            let step = doc.block(false, false);
            let (answer, replaced) = if sent_again {
                assert!(matches!(asks(&step)[..], [CaretAsk::Changed(_)]));
                (items(), span((1, 8), (3, 7), "x"))
            } else {
                assert_eq!(shown(&step), ends);
                (plain(), span((1, 4), (3, 3), "x"))
            };
            let step = doc.viewed(doc.asked(), answer);
            assert_eq!(edits(&step), [replaced], "sent again: {sent_again}");
        }
    }

    // Bold is no other than a list there.
    let mut doc = across();
    let select = doc.surface().unwrap().select;
    doc.key(Key::Bold, select);
    doc.suspend();
    assert_eq!(shown(&doc.resume()), ends);
}

/// The same when the engine refuses it, or when it does not get as far as the engine.
#[test]
fn a_letter_replaces_the_whole_selection_also_when_what_was_set_on_it_is_refused() {
    let ends = [(1, 4), (3, 3)];
    for refused in [true, false] {
        let (mut doc, lost) = listed_across();
        let step = if refused {
            doc.refused(&lost, WebErrorCode::Unsupported)
        } else {
            doc.rejected(WebErrorCode::Unsupported, &lost)
        };
        assert_eq!(step.notice, Some(Notice::Unset));
        assert!(doc.draft().is_none(), "the letter still waits for its turn");
        assert_eq!(shown(&step), ends);
        let step = doc.viewed(doc.asked(), chosen(point(1, 4), caret(3, 3, "Fourth"), 0));
        assert_eq!(edits(&step), [span((1, 4), (3, 3), "x")]);
    }

    // Done again after a restart, and refused then.
    let (mut doc, lost) = listed_across();
    doc.block(true, false);
    doc.suspend();
    doc.resume();
    let answer = chosen(point(1, 4), caret(3, 3, "Fourth"), 0);
    doc.viewed(doc.asked(), answer.clone());
    doc.block(false, true);
    let step = doc.rejected(WebErrorCode::Unsupported, &lost);
    assert_eq!(shown(&step), ends);
    doc.viewed(doc.asked(), answer.clone());
    let mut step = doc.block(false, false);
    if edits(&step).is_empty() {
        assert_eq!(shown(&step), ends);
        step = doc.viewed(doc.asked(), answer);
    }
    assert_eq!(edits(&step), [span((1, 4), (3, 3), "x")]);

    // Behind a letter that is in, and that the selection was made after.
    let mut doc = placed(3, 1, 4, "text");
    assert_eq!(edits(&doc.input("texts", (5, 5))).len(), 1);
    let lost = sent(&doc.key(Key::Paragraph(ParagraphFormat::Bullets), (1, 3)));
    assert!(doc.text("y", (1, 3)).intents.is_empty());
    let step = doc.refused(&lost, WebErrorCode::Unsupported);
    assert!(asks(&step).is_empty(), "the letter is not answered yet");
    assert_eq!(shown(&doc.advanced(true)), [(1, 1), (1, 3)]);
    let step = doc.viewed(doc.asked(), chosen(point(1, 1), caret(1, 3, "texts"), 0));
    assert_eq!(edits(&step), [text(1, 1, 3, "y")]);
}

/// A selection made in text that is lost is none any more: its place could be any other text.
#[test]
fn a_selection_in_a_letter_that_was_lost_goes_with_it() {
    for suspended in [true, false] {
        let mut doc = placed(3, 1, 4, "text");
        let mut lost = sent(&doc.input("texts", (5, 5)));
        lost.extend(sent(
            &doc.key(Key::Paragraph(ParagraphFormat::Bullets), (1, 5)),
        ));
        assert_eq!(lost.len(), 2);
        let step = if suspended {
            doc.suspend();
            doc.resume()
        } else {
            doc.rejected(WebErrorCode::Limit, &lost)
        };
        let [anchor, focus] = shown(&step);
        assert_eq!(anchor, focus, "suspended: {suspended}");
    }
}
