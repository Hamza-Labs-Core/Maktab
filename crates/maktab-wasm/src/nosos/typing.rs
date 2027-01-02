//! Letters typed one after the other, several of which can come as one edit.

use nosos_core::edit::{DocPos, EditSession};
use nosos_core::{Block, Format};

/// Put `letters`, which are `text` cut into its characters, in at `first`, as if each had come
/// by itself: the engine joins only single letters to one undo step. With `join` they go on
/// with the word typed right before them. Either all of them are put in, or the session stays
/// as it was, with the word before them still open.
///
/// An open transaction of the engine keeps a copy of the paragraph for every letter until it
/// ends, which for a long text and a paragraph of many parts is more than there is memory. So
/// several letters are never typed inside one.
pub(super) fn type_letters<'a>(
    session: &mut EditSession,
    first: DocPos,
    text: &str,
    letters: impl Iterator<Item = &'a str>,
    look: Option<&Format>,
    join: bool,
) -> nosos_core::Result<DocPos> {
    let several = !nosos_text::is_single_grapheme(text);
    let tracked = session.document().track_changes;
    let locked = match session.document().blocks.get(first.block) {
        Some(Block::Paragraph(paragraph)) => {
            paragraph.format.control_locked
                || paragraph.runs.iter().any(|run| run.format.control_locked)
        }
        _ => false,
    };
    let type_all = |session: &mut EditSession| -> nosos_core::Result<DocPos> {
        // Letters typed at the caret start a typing run, or continue the run when the shell
        // says so. Anything else stands alone.
        if !join {
            session.break_typing_coalesce();
        }
        let mut at = first;
        for letter in letters {
            at = session.insert_text(at, letter, look, true)?;
        }
        Ok(at)
    };
    if several && (tracked || locked) {
        // Any of the letters can be refused behind others, so what was there is kept: once, not
        // for every letter. A tracked one is a change of its own, for which the engine writes
        // the document anew. And beside locked text a letter can join the signs around it to
        // one character, which moves the place of the next one into the locked text.
        let before = session.clone();
        let typed = type_all(session);
        if typed.is_err() {
            *session = before;
        }
        return typed;
    }
    if several {
        // Nothing in this paragraph is locked, wherever the letters go. So there only has to be
        // room, and all of them at once need as much as one after the other. Taken out again,
        // they leave nothing behind.
        session.begin_transaction();
        let fits = session.insert_text(first, text, look, false);
        session.rollback_transaction();
        fits?;
        return type_all(session);
    }
    if join || tracked {
        // The engine refuses a letter before it changes anything, and joins no tracked ones.
        return type_all(session);
    }
    session.begin_transaction();
    let typed = type_all(session);
    if typed.is_ok() {
        session.commit_transaction();
    } else {
        session.rollback_transaction();
    }
    typed
}

#[cfg(test)]
mod tests {
    use super::*;
    use nosos_core::edit::MAX_PARAGRAPH_BYTES;
    use nosos_core::{Document, Paragraph, Run};
    use std::sync::Arc;
    use unicode_segmentation::UnicodeSegmentation;

    fn run(text: &str, format: Format) -> Run {
        Run {
            text: text.to_owned(),
            format,
            picture: None,
        }
    }

    fn session(runs: Vec<Run>) -> EditSession {
        let paragraph = Paragraph {
            runs,
            ..Paragraph::default()
        };
        EditSession::from_document(Document {
            blocks: vec![Block::Paragraph(Box::new(paragraph))],
            ..Document::default()
        })
    }

    fn text(session: &EditSession) -> String {
        session.paragraph_text(0).unwrap()
    }

    fn put(session: &mut EditSession, text: &str, join: bool) -> nosos_core::Result<DocPos> {
        let end = DocPos::new(0, self::text(session).len());
        type_letters(session, end, text, text.graphemes(true), None, join)
    }

    /// Where the session is in its history.
    fn history(session: &EditSession) -> (u64, Vec<u64>, bool, bool) {
        (
            session.revision(),
            session.checkpoint_revisions().collect(),
            session.can_undo(),
            session.can_redo(),
        )
    }

    /// A paragraph of many runs that cannot be joined. Every copy of it holds the font of its
    /// first run once more, so the owners of that name are the copies there are, also those the
    /// engine keeps to itself. They are counted before each letter.
    #[test]
    fn copies_of_a_paragraph_do_not_add_up_with_the_letters() {
        const RUNS: u32 = 300;
        // With locked text in it, what was there is kept until all letters are in.
        for (locked, kept) in [(false, 0), (true, 1)] {
            let font: Arc<str> = "Counted".into();
            let runs = (1..=RUNS).map(|id| {
                let mut format = Format {
                    run: id,
                    ..Format::default()
                };
                if id == 1 {
                    format.font = font.clone();
                    format.control = u32::from(locked);
                    format.control_locked = locked;
                }
                run("a", format)
            });
            let mut session = session(runs.collect());
            let old = text(&session);
            let before = Arc::strong_count(&font);
            let typed = "b".repeat(256);

            let mut copies = Vec::new();
            let letters = typed
                .graphemes(true)
                .inspect(|_| copies.push(Arc::strong_count(&font) - before));
            let end = DocPos::new(0, old.len());
            type_letters(&mut session, end, &typed, letters, None, false).unwrap();

            // None is left of the look whether they fit, and then there is the one for Undo.
            assert_eq!(copies.len(), typed.len());
            assert_eq!(copies[0], kept);
            assert!(copies[1..].iter().all(|now| *now == kept + 1), "{copies:?}");
            assert_eq!(Arc::strong_count(&font), before + 1);
            let Block::Paragraph(paragraph) = &session.document().blocks[0] else {
                panic!("a paragraph");
            };
            assert!(paragraph.runs.len() >= RUNS as usize);

            assert_eq!(text(&session), format!("{old}{typed}"));
            assert!(session.undo());
            assert_eq!(text(&session), old);
            assert!(!session.can_undo(), "one step");
            assert!(session.redo());
            assert_eq!(text(&session), format!("{old}{typed}"));
            assert_eq!(Arc::strong_count(&font), before + 1);
        }
    }

    /// Two signs, the first of them locked or not, that one letter between them makes one
    /// character of. What is typed next goes in front of it then.
    fn joinable(locked: bool) -> (EditSession, DocPos) {
        let first = Format {
            run: 1,
            control: 1,
            control_locked: locked,
            ..Format::default()
        };
        let second = Format {
            run: 2,
            ..Format::default()
        };
        let runs = vec![run("a\u{1F469}", first), run("\u{1F467} ", second)];
        (session(runs), DocPos::new(0, 5))
    }

    fn type_at(
        session: &mut EditSession,
        at: DocPos,
        text: &str,
        join: bool,
    ) -> nosos_core::Result<DocPos> {
        type_letters(session, at, text, text.graphemes(true), None, join)
    }

    #[test]
    fn letters_whose_place_moves_into_locked_text_are_all_taken_back() {
        // Alone the first letter is taken and the second one is not.
        let (mut alone, place) = joinable(true);
        let next = type_at(&mut alone, place, "\u{200D}", false).unwrap();
        assert!(type_at(&mut alone, next, "x", true).is_err());

        let (mut session, place) = joinable(true);
        put(&mut session, "b", false).unwrap();
        put(&mut session, "c", false).unwrap();
        assert!(session.undo());
        for join in [false, true] {
            let before = history(&session);
            assert!(before.2 && before.3, "something to undo and to redo");
            let blocks = format!("{:?}", session.document().blocks);
            assert!(type_at(&mut session, place, "\u{200D}x", join).is_err());
            assert_eq!(format!("{:?}", session.document().blocks), blocks);
            assert_eq!(history(&session), before);
        }
        assert!(session.redo());
        assert_eq!(text(&session), "a\u{1F469}\u{1F467} bc");

        // A word typed in the same paragraph goes on after a refusal.
        put(&mut session, "d", false).unwrap();
        assert!(type_at(&mut session, place, "\u{200D}x", false).is_err());
        put(&mut session, "ef", true).unwrap();
        assert!(session.undo());
        assert_eq!(text(&session), "a\u{1F469}\u{1F467} bc", "one step");
    }

    /// Where nothing is locked the letters go where they always went, each by itself.
    #[test]
    fn letters_whose_place_moves_go_where_they_go_one_by_one() {
        let (mut together, place) = joinable(false);
        type_at(&mut together, place, "\u{200D}x", false).unwrap();
        let (mut alone, place) = joinable(false);
        let next = type_at(&mut alone, place, "\u{200D}", false).unwrap();
        type_at(&mut alone, next, "x", true).unwrap();
        assert_eq!(text(&together), text(&alone));
        assert_eq!(history(&together), history(&alone));
    }

    /// Letters there is no room for leave the text, both ways of the history and the word
    /// before them alone.
    #[test]
    fn letters_that_do_not_fit_leave_everything_as_it_was() {
        let full = "a".repeat(MAX_PARAGRAPH_BYTES - 3);
        let mut session = session(vec![run(&full, Format::default())]);
        put(&mut session, "b", false).unwrap();
        for (letters, join) in [("cde", true), ("cde", false)] {
            let before = history(&session);
            assert!(put(&mut session, letters, join).is_err());
            assert_eq!(text(&session), format!("{full}b"));
            assert_eq!(history(&session), before);
        }
        // The word goes on, and is full then, for one letter too.
        put(&mut session, "cd", true).unwrap();
        for join in [true, false] {
            let before = history(&session);
            assert!(put(&mut session, "e", join).is_err());
            assert_eq!(history(&session), before);
        }
        assert_eq!(text(&session), format!("{full}bcd"));
        assert!(session.undo());
        assert_eq!(text(&session), full);
        assert!(!session.can_undo(), "one step");

        // What was taken back can still be done again after a refusal.
        let before = history(&session);
        assert!(before.3);
        assert!(put(&mut session, "bcde", false).is_err());
        assert_eq!(history(&session), before);
        assert!(session.redo());
        assert_eq!(text(&session), format!("{full}bcd"));
    }

    /// The same where changes are tracked, when a letter is refused behind others.
    #[test]
    fn tracked_letters_are_all_taken_back_when_one_is_refused() {
        let mut session = EditSession::new_blank(false);
        put(&mut session, "Old", false).unwrap();
        session.set_tracking(true).unwrap();
        let before = history(&session);
        let large = "x".repeat(MAX_PARAGRAPH_BYTES + 1);
        let end = DocPos::new(0, 3);
        let letters = ["a", "b", large.as_str()].into_iter();
        let refused = type_letters(&mut session, end, "ab..", letters, None, true);
        assert!(refused.is_err());
        assert_eq!(text(&session), "Old");
        assert_eq!(history(&session), before);

        put(&mut session, "ab", false).unwrap();
        assert_eq!(text(&session), "Oldab");
        while session.document().track_changes && session.undo() {}
        assert_eq!(text(&session), "Old");
    }
}
