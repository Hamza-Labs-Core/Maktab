//! Caret stops of a piece of text in UTF-16 code units and UTF-8 bytes.
//!
//! The browser counts UTF-16 code units, the engines count UTF-8 bytes, and a caret
//! may only rest between extended grapheme clusters. Every conversion here goes
//! through the list of stops, so a vowel mark is never separated from its letter, a
//! surrogate pair is never split and an emoji family stays one unit. Text is never
//! reordered or normalized: logical order in, logical order out.
//!
//! Segmentation is `unicode-segmentation`, the crate `nosos-text` shapes with, resolved
//! once for the whole workspace so the shell and the Nosos worker agree on every stop.

use maktab_protocol::web::frame::TextEdit;
use maktab_protocol::web::patch::Selection;
use maktab_protocol::web::text::{Boundary, Target, TextWindow, MAX_WINDOW_TEXT_BYTES};
use maktab_protocol::web::WebErrorCode;
use std::ops::Range;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Which stop a position inside a cluster moves to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Snap {
    /// The start of the cluster.
    Back,
    /// The end of the cluster.
    Forward,
}

/// Every caret stop of `text`, from the origin to its end.
pub fn stops(text: &str) -> Vec<Boundary> {
    let mut out = vec![Boundary { utf16: 0, utf8: 0 }];
    let (mut utf16, mut utf8) = (0u32, 0u32);
    for cluster in text.graphemes(true) {
        utf16 = utf16.saturating_add(cluster.encode_utf16().count() as u32);
        utf8 = utf8.saturating_add(cluster.len() as u32);
        out.push(Boundary { utf16, utf8 });
    }
    out
}

/// True when a caret may rest at byte `at` of `text`.
pub fn is_boundary(text: &str, at: usize) -> bool {
    if at > text.len() || !text.is_char_boundary(at) {
        return false;
    }
    GraphemeCursor::new(at, text.len(), true)
        .is_boundary(text, 0)
        .unwrap_or(false)
}

/// Nearest caret stop at or before byte `at`.
pub fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    if is_boundary(text, at) {
        return at;
    }
    GraphemeCursor::new(at, text.len(), true)
        .prev_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(0)
}

/// Nearest caret stop at or after byte `at`.
pub fn ceil_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    if is_boundary(text, at) {
        return at;
    }
    GraphemeCursor::new(at, text.len(), true)
        .next_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(text.len())
}

/// Whether each letter of a script is a word of its own to the rules of Unicode, which know
/// no words of languages that put no space between them.
fn stands_alone(c: char) -> bool {
    matches!(c, '\u{E00}'..='\u{EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}'
        | '\u{3005}'..='\u{3007}' | '\u{3040}'..='\u{309F}' | '\u{3400}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// Signs that are not seen and part no word, such as the soft hyphen and those that say
/// which way the text runs.
fn unseen(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Whether a word goes on from the text before byte `at` to the one after it.
fn word_goes_on(text: &str, at: usize) -> bool {
    // The geresh is a letter to the rules, as in a shortened word.
    let letter = |c: char| c == '\u{5F3}' || c.is_alphabetic() && !stands_alone(c);
    let hebrew = |c: char| matches!(c, '\u{5D0}'..='\u{5F2}' | '\u{FB1D}'..='\u{FB4F}');
    let of_word = |c: char| c == '_' || c.is_numeric() || letter(c);
    // A mark inside a word or a number, as in "don't" and "1,5".
    let inside = |a: Option<char>, mark: char, b: Option<char>| match (a, b) {
        (Some(a), Some(b)) if letter(a) && letter(b) => {
            "'\u{2018}\u{2019}.:\u{B7}\u{5F4}".contains(mark)
                || mark == '"' && hebrew(a) && hebrew(b)
        }
        (Some(a), Some(b)) if a.is_numeric() && b.is_numeric() => {
            "'\u{2018}\u{2019}.,;\u{60C}\u{66B}\u{66C}".contains(mark)
        }
        _ => false,
    };
    let first = |cluster: &str| cluster.chars().next();
    let seen = |c: &char| !unseen(*c);
    let back = text[..at].graphemes(true).rev().filter_map(first);
    let mut back = back.filter(seen);
    if text[at..].starts_with(unseen) {
        // It belongs to what it follows.
        return back.next().is_some_and(|c| c == '_' || c.is_alphanumeric());
    }
    let mut on = text[at..].graphemes(true).filter_map(first).filter(seen);
    match (back.next(), on.next()) {
        (Some(a), Some('\'')) if hebrew(a) => true,
        (Some(a), Some(b)) if of_word(a) => of_word(b) || inside(Some(a), b, on.next()),
        (Some(a), Some(b)) if of_word(b) => inside(back.next(), a, Some(b)),
        _ => false,
    }
}

/// The word byte `at` is inside of, not at an edge of. These are the main rules of Unicode
/// for words, written out for the letters and signs people type here. The full tables are
/// longer than all of this. A rare sign they know and this does not ends the word.
pub fn word_around(text: &str, at: usize) -> Option<(usize, usize)> {
    if !is_boundary(text, at) || !word_goes_on(text, at) {
        return None;
    }
    let (mut start, mut end) = (at, at);
    while start > 0 && word_goes_on(text, start) {
        start = floor_boundary(text, start - 1);
    }
    while end < text.len() && word_goes_on(text, end) {
        end = ceil_boundary(text, end + 1);
    }
    let word = text[start..end].chars().any(char::is_alphanumeric);
    word.then_some((start, end))
}

/// Text from UTF-16 code units as the DOM hands them over. A lone surrogate is
/// refused instead of being replaced, so nothing is silently changed.
pub fn decode_utf16(units: &[u16]) -> Result<String, WebErrorCode> {
    String::from_utf16(units).map_err(|_| WebErrorCode::BadFrame)
}

/// The caret stops of one piece of text, searchable in either unit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GraphemeIndex {
    stops: Vec<Boundary>,
}

impl GraphemeIndex {
    pub fn new(text: &str) -> Self {
        Self { stops: stops(text) }
    }

    /// Adopt the stops a window carries, after checking them against its text.
    pub fn of_window(window: &TextWindow) -> Result<Self, WebErrorCode> {
        window.validate()?;
        // Well-formed stops are not enough: they must be the stops of this text.
        if window.stops != stops(&window.text) {
            return Err(WebErrorCode::BadFrame);
        }
        Ok(Self {
            stops: window.stops.clone(),
        })
    }

    pub fn stops(&self) -> &[Boundary] {
        &self.stops
    }

    /// The last stop: the length of the text in both units.
    pub fn terminal(&self) -> Boundary {
        self.stops
            .last()
            .copied()
            .unwrap_or(Boundary { utf16: 0, utf8: 0 })
    }

    /// UTF-8 offset of a UTF-16 offset that is exactly a stop.
    pub fn utf8_of(&self, utf16: u32) -> Option<u32> {
        self.stops
            .binary_search_by_key(&utf16, |stop| stop.utf16)
            .ok()
            .map(|at| self.stops[at].utf8)
    }

    /// UTF-16 offset of a UTF-8 offset that is exactly a stop.
    pub fn utf16_of(&self, utf8: u32) -> Option<u32> {
        self.stops
            .binary_search_by_key(&utf8, |stop| stop.utf8)
            .ok()
            .map(|at| self.stops[at].utf16)
    }

    fn snap(&self, found: Result<usize, usize>, snap: Snap) -> Boundary {
        match found {
            Ok(at) => self.stops[at],
            // `at` is where the offset would be inserted: the stop after it.
            Err(at) => match snap {
                Snap::Back => self.stops[at.saturating_sub(1)],
                Snap::Forward => self.stops.get(at).copied().unwrap_or(self.terminal()),
            },
        }
    }

    /// The stop for a UTF-16 offset. An offset inside a cluster moves as `snap` says
    /// and one past the end becomes the terminal stop.
    pub fn snap_utf16(&self, utf16: u32, snap: Snap) -> Boundary {
        if utf16 >= self.terminal().utf16 {
            return self.terminal();
        }
        self.snap(
            self.stops.binary_search_by_key(&utf16, |stop| stop.utf16),
            snap,
        )
    }

    /// The stop for a UTF-8 offset, snapped the same way.
    pub fn snap_utf8(&self, utf8: u32, snap: Snap) -> Boundary {
        if utf8 >= self.terminal().utf8 {
            return self.terminal();
        }
        self.snap(
            self.stops.binary_search_by_key(&utf8, |stop| stop.utf8),
            snap,
        )
    }

    /// The whole cluster a backward delete at `utf8` removes, as UTF-8 bytes.
    pub fn cluster_before(&self, utf8: u32) -> Option<Range<u32>> {
        let end = self.snap_utf8(utf8, Snap::Back);
        let at = self
            .stops
            .binary_search_by_key(&end.utf8, |stop| stop.utf8)
            .ok()?;
        let start = self.stops.get(at.checked_sub(1)?)?;
        Some(start.utf8..end.utf8)
    }

    /// The whole cluster a forward delete at `utf8` removes, as UTF-8 bytes.
    pub fn cluster_after(&self, utf8: u32) -> Option<Range<u32>> {
        let start = self.snap_utf8(utf8, Snap::Forward);
        let at = self
            .stops
            .binary_search_by_key(&start.utf8, |stop| stop.utf8)
            .ok()?;
        let end = self.stops.get(at + 1)?;
        Some(start.utf8..end.utf8)
    }
}

/// A bounded window of one paragraph around byte `focus`.
///
/// The cuts are caret stops of the whole paragraph, found before the window is taken,
/// so a window never starts or ends inside a cluster of the full text.
pub fn window(
    paragraph: &str,
    target: Target,
    rev: u32,
    focus: usize,
    selection: Selection,
) -> TextWindow {
    let focus = focus.min(paragraph.len());
    let (start, end) = if paragraph.len() <= MAX_WINDOW_TEXT_BYTES {
        (0, paragraph.len())
    } else {
        let start = floor_boundary(paragraph, focus.saturating_sub(MAX_WINDOW_TEXT_BYTES / 2));
        let mut end = floor_boundary(paragraph, start + MAX_WINDOW_TEXT_BYTES);
        if end <= focus {
            // One cluster is longer than a window. It is kept whole around the
            // focus, so the window is never empty and never cuts it.
            end = ceil_boundary(paragraph, focus);
        }
        (start, end.max(start))
    };
    let text = &paragraph[start..end];
    TextWindow {
        target,
        rev,
        start_byte: start as u32,
        text: text.to_owned(),
        stops: stops(text),
        selection,
    }
}

/// The change from `old` to `new` as a range of `old` in UTF-16 units and the text
/// that replaces it, on whole clusters: what a text field selects and types over, so
/// its own undo can take the change back.
pub fn surface_change(old: &str, new: &str) -> Option<(u32, u32, String)> {
    let edit = diff_edit(old, new, 0)?;
    let units = |end: u32| old[..end as usize].encode_utf16().count() as u32;
    Some((units(edit.start), units(edit.end), edit.text))
}

/// The largest change, in bytes or UTF-16 units, a text field takes as typing.
pub const MAX_TYPED_SURFACE_CHANGE: usize = 16 * 1024;

/// The change from `old` to `new` that a text field may take as typing, so that its
/// own undo can take it back: only when the field has focus, since typing goes to
/// whatever has it, and only when small, since a browser takes long over a large
/// one and nobody undoes it a keystroke at a time. Otherwise the value is set.
pub fn typed_surface_change(old: &str, new: &str, focused: bool) -> Option<(u32, u32, String)> {
    if !focused {
        return None;
    }
    surface_change(old, new).filter(|(start, end, insert)| {
        insert.len() <= MAX_TYPED_SURFACE_CHANGE
            && end.saturating_sub(*start) as usize <= MAX_TYPED_SURFACE_CHANGE
    })
}

/// The difference between two texts as one edit of whole clusters.
///
/// A plain character difference can start inside a cluster: adding a kasra to a letter
/// differs only by the mark. This edit is widened until both of its ends are caret
/// stops of the old and of the new text, so it replaces the affected cluster with its
/// base kept.
pub fn diff_edit(old: &str, new: &str, block: u32) -> Option<TextEdit> {
    if old == new {
        return None;
    }
    let common = old
        .as_bytes()
        .iter()
        .zip(new.as_bytes())
        .take_while(|(a, b)| a == b)
        .count();
    // The bytes before `prefix` are the same in both texts, so one character boundary
    // serves both. Step back while either text has a cluster running across it.
    let mut prefix = common;
    while !old.is_char_boundary(prefix) {
        prefix -= 1;
    }
    loop {
        let stop = floor_boundary(old, prefix).min(floor_boundary(new, prefix));
        if stop == prefix {
            break;
        }
        prefix = stop;
    }
    let limit = old.len().min(new.len()) - prefix;
    let common = old
        .as_bytes()
        .iter()
        .rev()
        .zip(new.as_bytes().iter().rev())
        .take(limit)
        .take_while(|(a, b)| a == b)
        .count();
    // Likewise the bytes after the ends are shared. Step forward to a stop of both.
    let (mut old_end, mut new_end) = (old.len() - common, new.len() - common);
    loop {
        while !old.is_char_boundary(old_end) {
            old_end += 1;
            new_end += 1;
        }
        let step =
            (ceil_boundary(old, old_end) - old_end).max(ceil_boundary(new, new_end) - new_end);
        if step == 0 {
            break;
        }
        old_end += step;
        new_end += step;
    }
    Some(TextEdit {
        block,
        start: u32::try_from(prefix).ok()?,
        end: u32::try_from(old_end).ok()?,
        text: new[prefix..new_end].to_owned(),
    })
}
