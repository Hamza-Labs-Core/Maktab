//! S01-03 part 2, shell side: one paragraph of an engine document edited in place.
//!
//! The paragraph state machine, the accessibility decisions and the session's handling
//! of a file the engine writes are all sans-I/O, so they are driven here directly.
//! Every fixture is synthetic.
#![cfg(not(target_arch = "wasm32"))]

use maktab_protocol::web::frame::{Caret, Command, DocEdit, FormatPatch, TextEdit};
use maktab_protocol::web::patch::{Affinity, TextPoint};
use maktab_protocol::web::{LocalFormat, WebEngine, WebErrorCode};
use maktab_web::commands::{is_command_enabled, CommandId};
use maktab_web::files::{LocalSource, SaveDestination, SaveOutcome};
use maktab_web::locale::{Locale, LocaleStrings};
use maktab_web::nosos::document::{Intent, Key, Notice, RichDocument, Step};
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
    // A collapsed selection formats nothing, and the key is still not typed.
    let step = doc.key(Key::Bold, (2, 2));
    assert!(step.handled && step.intents.is_empty());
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
        "left:97px;top:17px;width:624px;min-height:19px;font-size:14px;line-height:19px"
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
        "\u{627}\u{644}\u{641}\u{642}\u{631}\u{629} \u{662} \u{645}\u{646} \u{667}\u{662}"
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
