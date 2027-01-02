//! What the accessibility tree and the layout say about a document edited in place.
//!
//! The engine paints pixels. Assistive technology reads the paragraph mirror and one
//! textbox: the plain surface for text files, the caret overlay for a document the
//! engine edits. Never both. Everything here is a pure function of state.

use super::document::Notice;
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::overlay::is_rtl_text;
use maktab_protocol::web::frame::{marks, CellAt, ParagraphFormat};
use maktab_protocol::web::patch::PatchStatus;
use maktab_protocol::web::WebErrorCode;

/// How the open document can be used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Shown by the engine and not editable here.
    Reading,
    /// Edited in place through the caret overlay.
    Editing,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::Editing => "editing",
        }
    }
}

/// The mode of an engine document. `None` for plain text, which the shell edits itself.
pub const fn mode(active: bool, rich: bool, plain_text: bool) -> Option<Mode> {
    if !active || plain_text {
        None
    } else if rich {
        Some(Mode::Editing)
    } else {
        Some(Mode::Reading)
    }
}

/// What the shell says of a document that is only read, with the reason when the file
/// itself gives one.
pub fn reading_text(held: Option<PatchStatus>, s: &LocaleStrings) -> &str {
    match held {
        Some(PatchStatus::Signed) => &s.rich_held_signed,
        Some(PatchStatus::Restricted) => &s.rich_held_restricted,
        _ => &s.rich_mode_reading,
    }
}

/// Why the engine did not write the edited document. The edits stay on the page.
pub fn refusal_text(code: WebErrorCode, s: &LocaleStrings) -> &str {
    match code {
        WebErrorCode::UnsafeExport => &s.rich_save_refused,
        WebErrorCode::Limit => &s.rich_save_too_large,
        _ => &s.save_failed,
    }
}

/// Which element is the single textbox of the editor.
pub const fn textbox_id(rich: bool) -> &'static str {
    if rich {
        OVERLAY_ID
    } else {
        "editorSurface"
    }
}

pub const OVERLAY_ID: &str = "caretOverlay";
/// The caret that is seen, and the outline of the selection.
pub const CARET_ID: &str = "docCaret";
pub const SELECTION_ID: &str = "docSelection";

/// Style of what is at the caret, for the shell to set piece by piece: the input element,
/// so that the window of an input method opens there, and the caret itself. `height` is
/// that of the view. The input element stays inside it: a browser scrolls to one that is
/// not.
pub fn overlay_style(caret: [i32; 4], scroll: i32, height: Option<i32>) -> String {
    let [left, top, _, line] = caret;
    let line = line.max(1);
    let mut top = top.saturating_sub(scroll);
    if let Some(height) = height {
        top = top.clamp(0, height.saturating_sub(line).max(0));
    }
    format!("left:{}px;top:{}px;height:{}px", left, top, line,)
}

/// The outline of what is selected, as an SVG path.
pub fn selection_path(rects: &[[i32; 4]]) -> String {
    use std::fmt::Write;
    let mut path = String::new();
    for [left, top, width, height] in rects {
        let _ = write!(path, "M{left} {top}h{width}v{height}h-{width}z");
    }
    path
}

/// The part of the document a selection is drawn in: the view and as much around it.
pub fn band(scroll: i32, height: i32) -> [i32; 2] {
    let around = height.max(400);
    [
        scroll.saturating_sub(around),
        scroll.saturating_add(height).saturating_add(around),
    ]
}

/// Language tag for the paragraph, when its script decides it.
pub fn lang(text: &str) -> Option<&'static str> {
    is_rtl_text(text).then_some("ar")
}

pub const fn dir(rtl: bool) -> &'static str {
    if rtl {
        "rtl"
    } else {
        "ltr"
    }
}

/// Accessible name of the overlay: which paragraph it edits, in the reader's digits.
/// `template` carries `{n}` and `{total}`.
pub fn paragraph_label(template: &str, locale: Locale, block: u32, blocks: u32) -> String {
    let number = block.saturating_add(1);
    template
        .replace("{n}", &format_localized_count(locale, number as usize))
        .replace(
            "{total}",
            &format_localized_count(locale, blocks.max(number) as usize),
        )
}

/// Accessible name of the overlay in a cell of a table. `template` has `{row}` and
/// `{col}` too.
pub fn cell_label(template: &str, locale: Locale, cell: CellAt, block: u32, blocks: u32) -> String {
    let number = |at: u32| format_localized_count(locale, at.saturating_add(1) as usize);
    paragraph_label(template, locale, block, blocks)
        .replace("{row}", &number(cell.row))
        .replace("{col}", &number(cell.col))
}

/// Scroll position that brings the caret into a view of `height` pixels, if it is not
/// already inside it.
pub fn scroll_into_view(caret: [i32; 4], scroll: i32, height: i32) -> Option<i32> {
    const MARGIN: i32 = 24;
    let (top, bottom) = (caret[1], caret[1].saturating_add(caret[3]));
    if top < scroll {
        Some(top.saturating_sub(MARGIN).max(0))
    } else if height > 0 && bottom > scroll.saturating_add(height) {
        Some(bottom.saturating_sub(height).saturating_add(MARGIN))
    } else {
        None
    }
}

/// How much of a view of this `height` is seen: an on-screen keyboard lies over the page in
/// some browsers, and does not make it smaller. `top` is where the view starts and `end`
/// where the visible part of the window stops. Where next to nothing is left of the view it
/// is not the keyboard that covers it, and one line still has to have room.
pub fn seen_height(height: i32, top: f64, end: f64) -> i32 {
    const LINE: i32 = 40;
    let seen = (end - top).floor().clamp(0.0, f64::from(i32::MAX)) as i32;
    seen.max(LINE).min(height)
}

/// Whether the keys of a phone came or went, or it was turned. `room` is the visible height of
/// the window without the browser's zoom, which makes it smaller too and is no such thing.
pub fn is_other_room(before: f64, room: f64) -> bool {
    // Zooming rounds. No keyboard is this low.
    (before - room).abs() > 24.0
}

/// What a way to set paragraphs is called, on its button and when it was done.
pub fn paragraph_name(format: ParagraphFormat, strings: &LocaleStrings) -> &str {
    match format {
        ParagraphFormat::Normal => &strings.rich_normal,
        ParagraphFormat::Heading1 => &strings.rich_heading1,
        ParagraphFormat::Heading2 => &strings.rich_heading2,
        ParagraphFormat::Heading3 => &strings.rich_heading3,
        ParagraphFormat::AlignStart => &strings.rich_align_start,
        ParagraphFormat::AlignCenter => &strings.rich_align_center,
        ParagraphFormat::AlignEnd => &strings.rich_align_end,
        ParagraphFormat::Justify => &strings.rich_justify,
        ParagraphFormat::Ltr => &strings.rich_ltr,
        ParagraphFormat::Rtl => &strings.rich_rtl,
        ParagraphFormat::Bullets => &strings.rich_bullets,
        ParagraphFormat::Numbers => &strings.rich_numbers,
        ParagraphFormat::NoList => &strings.rich_list_left,
    }
}

/// What a screen reader says after a change the user cannot see from the text:
/// a format switched, paragraphs set, or a list level. Levels are counted from one, in the reader's
/// digits. Other notices are errors, shown and said by the shell.
pub fn notice_text(notice: Notice, strings: &LocaleStrings, locale: Locale) -> Option<String> {
    Some(match notice {
        Notice::Format { mark, on } => {
            let name = match mark {
                marks::BOLD => &strings.rich_bold,
                marks::ITALIC => &strings.rich_italic,
                marks::UNDERLINE => &strings.rich_underline,
                _ => return None,
            };
            let template = if on {
                &strings.rich_format_on
            } else {
                &strings.rich_format_off
            };
            template.replace("{name}", name)
        }
        Notice::Cleared => strings.rich_format_cleared.clone(),
        Notice::List(Some(level)) => strings.rich_list_level.replace(
            "{n}",
            &format_localized_count(locale, usize::from(level) + 1),
        ),
        Notice::List(None) => strings.rich_list_left.clone(),
        Notice::Paragraph(format) => paragraph_name(format, strings).to_owned(),
        Notice::Unset
        | Notice::Conflict
        | Notice::Full
        | Notice::TooLong
        | Notice::Rejected
        | Notice::OverTable
        | Notice::Untaken
        | Notice::Uncopied
        | Notice::Waiting => return None,
    })
}
