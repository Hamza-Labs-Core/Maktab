//! Text positions between UIKit or Compose, which count UTF-16 units, and the engines, which
//! count UTF-8 bytes.
//!
//! A position that would split a surrogate pair does not exist in the text at all. A position
//! inside a letter with its marks exists, but no caret may be committed there: it would tear a
//! fatha off its letter. Both are refused, and told apart.

use crate::error::MobileError;
use unicode_segmentation::GraphemeCursor;

/// Longest text of one paragraph or cell that is edited on a phone, in UTF-16 units.
pub const MAX_EDIT_UTF16: usize = 32 * 1024;

/// What can be edited.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, uniffi::Enum)]
pub enum EditTarget {
    Paragraph { block: u32 },
    Cell { sheet: u32, row: u32, col: u32 },
}

/// A paragraph or a cell with its text.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct EditBlock {
    pub target: EditTarget,
    pub text: String,
    /// The text runs from right to left.
    pub rtl: bool,
}

impl EditBlock {
    pub(crate) fn paragraph(block: u32, text: String, rtl: bool) -> Self {
        Self {
            target: EditTarget::Paragraph { block },
            text,
            rtl,
        }
    }

    pub(crate) fn cell(sheet: u32, row: u32, col: u32, text: String, rtl: bool) -> Self {
        Self {
            target: EditTarget::Cell { sheet, row, col },
            text,
            rtl,
        }
    }
}

/// What a UTF-16 position is.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum BoundaryCheck {
    /// A caret may stand here. The same place in UTF-8 bytes.
    Valid {
        utf8: u32,
    },
    /// Between the two halves of one character.
    SurrogateSplit,
    /// Between a letter and its marks, or inside a joined emoji.
    GraphemeSplit,
    OutOfRange,
}

/// Every scalar boundary as `(utf16, utf8)`, the end included.
pub fn scalar_boundaries(text: &str) -> Vec<(u32, u32)> {
    let mut utf16 = 0u32;
    let mut pairs = Vec::with_capacity(text.len() / 2 + 1);
    for (utf8, letter) in text.char_indices() {
        pairs.push((utf16, utf8 as u32));
        utf16 += letter.len_utf16() as u32;
    }
    pairs.push((utf16, text.len() as u32));
    pairs
}

fn is_grapheme_boundary(text: &str, utf8: usize) -> bool {
    // The whole text is one chunk, so the cursor never asks for more.
    GraphemeCursor::new(utf8, text.len(), true)
        .is_boundary(text, 0)
        .unwrap_or(false)
}

/// Check one UTF-16 position of `text`.
pub fn check_boundary(text: &str, utf16: u32) -> BoundaryCheck {
    let mut at = 0u32;
    let mut found = None;
    for (utf8, letter) in text.char_indices() {
        if at >= utf16 {
            found = Some((at, utf8));
            break;
        }
        at += letter.len_utf16() as u32;
    }
    let (at, utf8) = found.unwrap_or((at, text.len()));
    if at < utf16 {
        BoundaryCheck::OutOfRange
    } else if at > utf16 {
        BoundaryCheck::SurrogateSplit
    } else if !is_grapheme_boundary(text, utf8) {
        BoundaryCheck::GraphemeSplit
    } else {
        BoundaryCheck::Valid { utf8: utf8 as u32 }
    }
}

/// The UTF-16 position of a UTF-8 position.
pub fn utf8_to_utf16(text: &str, utf8: usize) -> Option<u32> {
    let before = text.get(..utf8)?;
    u32::try_from(before.encode_utf16().count()).ok()
}

/// A checked range in UTF-8 bytes.
pub(crate) fn checked_range(
    text: &str,
    start: u32,
    end: u32,
) -> Result<(usize, usize), MobileError> {
    if start > end {
        return Err(MobileError::Unsupported);
    }
    let place = |utf16| match check_boundary(text, utf16) {
        BoundaryCheck::Valid { utf8 } => Ok(utf8 as usize),
        // The host looked at another text than this one.
        BoundaryCheck::OutOfRange => Err(MobileError::Stale),
        BoundaryCheck::SurrogateSplit | BoundaryCheck::GraphemeSplit => {
            Err(MobileError::Unsupported)
        }
    };
    Ok((place(start)?, place(end)?))
}

/// Text that belongs in one paragraph or cell: no line ends and no control characters.
pub(crate) fn is_plain_insert(text: &str) -> bool {
    text.encode_utf16().count() <= MAX_EDIT_UTF16
        && text
            .chars()
            .all(|letter| !letter.is_control() && letter != '\u{2028}' && letter != '\u{2029}')
}

/// The first caret position at or after `utf8`: inserted text can join what follows it.
pub(crate) fn caret_from(text: &str, utf8: usize) -> u32 {
    let mut at = utf8.min(text.len());
    while at < text.len() && !(text.is_char_boundary(at) && is_grapheme_boundary(text, at)) {
        at += 1;
    }
    utf8_to_utf16(text, at).unwrap_or(0)
}

/// One replacement that turns a text into another.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct TextChange {
    pub start_utf16: u32,
    pub end_utf16: u32,
    pub text: String,
}

/// The smallest replacement from `before` to `after` that cuts no letter from its marks, or
/// `None` when nothing changed. A host calls this once when the input method has finished, so
/// half-composed text never leaves the text field.
pub fn minimal_change(before: &str, after: &str) -> Option<TextChange> {
    if before == after {
        return None;
    }
    let mut start: usize = before
        .chars()
        .zip(after.chars())
        .take_while(|(old, new)| old == new)
        .map(|(letter, _)| letter.len_utf8())
        .sum();
    while !(is_grapheme_boundary(before, start) && is_grapheme_boundary(after, start)) {
        start -= before[..start]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8);
    }
    let mut tail: usize = before[start..]
        .chars()
        .rev()
        .zip(after[start..].chars().rev())
        .take_while(|(old, new)| old == new)
        .map(|(letter, _)| letter.len_utf8())
        .sum();
    while !(is_grapheme_boundary(before, before.len() - tail)
        && is_grapheme_boundary(after, after.len() - tail))
    {
        tail -= before[before.len() - tail..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
    }
    Some(TextChange {
        start_utf16: utf8_to_utf16(before, start)?,
        end_utf16: utf8_to_utf16(before, before.len() - tail)?,
        text: after[start..after.len() - tail].to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "ب\u{64e}😀A";

    #[test]
    fn the_design_vector_has_exactly_these_boundaries() {
        assert_eq!(
            scalar_boundaries(SAMPLE),
            [(0, 0), (1, 2), (2, 4), (4, 8), (5, 9)]
        );
        let checks: Vec<_> = (0..=6).map(|at| check_boundary(SAMPLE, at)).collect();
        assert_eq!(
            checks,
            [
                BoundaryCheck::Valid { utf8: 0 },
                BoundaryCheck::GraphemeSplit,
                BoundaryCheck::Valid { utf8: 4 },
                BoundaryCheck::SurrogateSplit,
                BoundaryCheck::Valid { utf8: 8 },
                BoundaryCheck::Valid { utf8: 9 },
                BoundaryCheck::OutOfRange,
            ]
        );
    }

    #[test]
    fn a_change_never_cuts_a_letter_from_its_marks() {
        // Taking the fatha away replaces the whole letter.
        let change = minimal_change(SAMPLE, "ب😀A").unwrap();
        assert_eq!((change.start_utf16, change.end_utf16), (0, 2));
        assert_eq!(change.text, "ب");
        // Another skin tone is another emoji, not half of one.
        let change = minimal_change("a👍🏻b", "a👍🏿b").unwrap();
        assert_eq!((change.start_utf16, change.end_utf16), (1, 5));
        assert_eq!(change.text, "👍🏿");
        assert_eq!(minimal_change("سلام", "سلام"), None);
    }
}
