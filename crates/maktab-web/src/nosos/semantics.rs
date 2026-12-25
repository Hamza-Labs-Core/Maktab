//! What the accessibility tree and the layout say about a document edited in place.
//!
//! The engine paints pixels. Assistive technology reads the paragraph mirror and one
//! textbox: the plain surface for text files, the caret overlay for a document the
//! engine edits. Never both. Everything here is a pure function of state.

use super::document::{Notice, Surface};
use crate::locale::{format_localized_count, Locale, LocaleStrings};
use crate::overlay::is_rtl_text;
use maktab_protocol::web::frame::marks;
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

/// Border of the canvas the overlay sits on, in CSS pixels.
const CANVAS_BORDER: i32 = 1;
/// The overlay is never narrower than this, so an empty paragraph can be typed in.
const MIN_WIDTH: i32 = 160;
const MIN_FONT: i32 = 9;
const MAX_FONT: i32 = 96;

/// Font size that fits a line of this height.
pub fn font_px(line_height: i32) -> i32 {
    (line_height.saturating_mul(10) / 13).clamp(MIN_FONT, MAX_FONT)
}

/// Every property [`overlay_style`] may set. The page's content policy refuses style
/// attributes, so the shell applies them one by one and clears the rest.
pub const OVERLAY_PROPERTIES: [&str; 8] = [
    "left",
    "top",
    "width",
    "height",
    "min-height",
    "font-size",
    "line-height",
    "opacity",
];

/// Inline style placing the overlay on its paragraph. Without a paragraph the overlay
/// stays focusable and takes no room.
pub fn overlay_style(surface: Option<&Surface>, scroll: i32) -> String {
    let Some(surface) = surface else {
        return "left:0;top:0;width:1px;height:1px;opacity:0".to_owned();
    };
    let [left, top, width, height] = surface.bounds;
    let line = surface.caret[3].max(1);
    let width = width.max(MIN_WIDTH);
    // A right-to-left paragraph keeps its right edge when it is widened.
    let left = if surface.rtl {
        left.saturating_add(surface.bounds[2]).saturating_sub(width)
    } else {
        left
    };
    format!(
        "left:{}px;top:{}px;width:{}px;height:{}px;font-size:{}px;line-height:{}px",
        left.saturating_add(CANVAS_BORDER),
        top.saturating_sub(scroll).saturating_add(CANVAS_BORDER),
        width,
        height.max(line),
        font_px(line),
        line,
    )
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

/// What a screen reader says after a change the user cannot see from the text:
/// a format switched, or a list level. Levels are counted from one, in the reader's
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
        Notice::Conflict | Notice::TooLong | Notice::Rejected => return None,
    })
}
