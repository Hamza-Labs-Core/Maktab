//! Letters typed one after the other, several of which can come as one edit.

use nosos_core::edit::{DocPos, EditSession};
use nosos_core::Format;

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
    if tracked && several {
        // Each letter is a tracked change, and the engine writes the document anew for it. Any
        // of them can be refused, so what was there is kept: once, not for every letter.
        let before = session.clone();
        let typed = type_all(session);
        if typed.is_err() {
            *session = before;
        }
        return typed;
    }
    if several {
        // All of it at once is refused for what any of its letters would be: the place is
        // locked, or there is no room. Typed text itself is never locked. Taken out again, it
        // leaves nothing behind.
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
    use nosos_core::{Block, Document, Paragraph, Run};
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
        let font: Arc<str> = "Counted".into();
        let runs = (1..=RUNS).map(|id| {
            let mut format = Format {
                run: id,
                ..Format::default()
            };
            if id == 1 {
                format.font = font.clone();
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
            .inspect(|_| copies.push(Arc::strong_count(&font)));
        let end = DocPos::new(0, old.len());
        type_letters(&mut session, end, &typed, letters, None, false).unwrap();

        // None is left of the look whether they fit, and then there is the one for Undo.
        assert_eq!(copies.len(), typed.len());
        assert_eq!(copies[0], before);
        assert!(
            copies[1..].iter().all(|now| *now == before + 1),
            "{copies:?}"
        );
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
