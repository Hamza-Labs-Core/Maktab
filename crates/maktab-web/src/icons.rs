//! Drawn vector icons for icon-only controls and state indicators.
//!
//! Every icon is a 24×24 stroke SVG that inherits `currentColor`, so it follows the
//! theme. Icons are decorative (`aria-hidden`): the control or state that shows one
//! carries the accessible name and a tooltip with the same text. Only directional
//! icons carry the `icon-dir` class, which mirrors them in right-to-left layouts.

macro_rules! icon {
    ($body:literal) => {
        concat!(
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">"#,
            $body,
            "</svg>"
        )
    };
    (dir $body:literal) => {
        concat!(
            r#"<svg class="icon-dir" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">"#,
            $body,
            "</svg>"
        )
    };
}

/// Save a copy: a floppy disk.
pub const SAVE: &str = icon!(
    r#"<path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z"/><polyline points="17 21 17 13 7 13 7 21"/><polyline points="7 3 7 8 15 8"/>"#
);

/// Keep editing: a pencil.
pub const EDIT: &str = icon!(
    r#"<path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L8 18l-4 1 1-4z"/><line x1="14" y1="6" x2="18" y2="10"/>"#
);

/// Theme toggle: a half-filled disc.
pub const THEME: &str = icon!(
    r#"<circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor"/>"#
);

/// Language switch: a character beside a Latin "A" (the translate mark).
pub const LANGUAGE: &str = icon!(
    r#"<path d="M4 5h9"/><path d="M8.5 3v2"/><path d="M11 5c-1 4-3.5 7-7 9"/><path d="M6 9c1.2 2 3 3.6 5 4.5"/><path d="M13 21l4-9 4 9"/><path d="M14.5 18h5"/>"#
);

/// Saved on this device: a drive with a check mark.
pub const SAVED_DEVICE: &str = icon!(
    r#"<rect x="3" y="13" width="18" height="7" rx="2"/><line x1="7" y1="16.5" x2="7.01" y2="16.5"/><polyline points="8.5 6.5 11 9 16 4"/>"#
);

/// Clean local session: a browser window.
pub const BROWSER: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><line x1="3" y1="9" x2="21" y2="9"/><line x1="6.5" y1="6.5" x2="6.51" y2="6.5"/><line x1="9" y1="6.5" x2="9.01" y2="6.5"/>"#
);

/// Unsaved local edits: a page with a filled dot.
pub const UNSAVED: &str = icon!(
    r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><polyline points="14 3 14 8 19 8"/><circle cx="12" cy="14.5" r="2.5" fill="currentColor"/>"#
);

/// Retry download: a circular arrow around a down arrow.
pub const RETRY_DOWNLOAD: &str = icon!(
    r#"<path d="M20 12a8 8 0 1 1-2.34-5.66"/><polyline points="20 4 20 8 16 8"/><line x1="12" y1="8" x2="12" y2="15"/><polyline points="9 12 12 15 15 12"/>"#
);

/// Queued files: stacked sheets.
pub const QUEUE: &str = icon!(
    r#"<polygon points="12 3 21 8 12 13 3 8 12 3"/><polyline points="3 12 12 17 21 12"/><polyline points="3 16 12 21 21 16"/>"#
);

/// Open the next queued file: skip forward (directional).
pub const NEXT: &str = icon!(dir
    r#"<polygon points="5 5 15 12 5 19 5 5"/><line x1="19" y1="5" x2="19" y2="19"/>"#
);

/// Save a recovery copy: a tray with a down arrow.
pub const DOWNLOAD: &str = icon!(
    r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/>"#
);

/// Stay on the current file (cancel): a cross.
pub const CANCEL: &str =
    icon!(r#"<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>"#);

/// Back to the launcher: a 2×2 app grid.
pub const LAUNCHER: &str = icon!(
    r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>"#
);

/// Coming soon: a clock.
pub const CLOCK: &str =
    icon!(r#"<circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15.5 14"/>"#);

/// No sign-in needed: an open padlock.
pub const UNLOCKED: &str = icon!(
    r#"<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.75-1.4"/>"#
);

/// Your files are not uploaded: a crossed-out cloud.
pub const CLOUD_OFF: &str = icon!(
    r#"<path d="M7.5 7.6A6 6 0 0 0 6 19h11"/><path d="M10.2 5.3A6 6 0 0 1 17.7 10H18a4 4 0 0 1 2.6 7"/><line x1="3" y1="3" x2="21" y2="21"/>"#
);

/// Current app in the suite switcher: a check mark.
pub const CHECK: &str = icon!(r#"<polyline points="5 12.5 10 17.5 19 7"/>"#);

/// A box.
pub const RECT: &str = icon!(r#"<rect x="3" y="6" width="18" height="12"/>"#);

/// A box with round corners.
pub const ROUNDED: &str = icon!(r#"<rect x="3" y="6" width="18" height="12" rx="5"/>"#);

/// An oval.
pub const ELLIPSE: &str = icon!(r#"<ellipse cx="12" cy="12" rx="9" ry="6"/>"#);

/// A diamond.
pub const DIAMOND: &str = icon!(r#"<polygon points="12 3 21 12 12 21 3 12"/>"#);

/// Text: a letter T.
pub const TEXT: &str = icon!(r#"<path d="M5 7V4h14v3M12 4v16M9 20h6"/>"#);

/// A line between two shapes.
pub const CONNECT: &str = icon!(
    r#"<rect x="3" y="3" width="6" height="6"/><rect x="15" y="15" width="6" height="6"/><path d="M6 9v9h9"/>"#
);

/// Move up.
pub const ARROW_UP: &str = icon!(r#"<path d="M12 20V4M5 11l7-7 7 7"/>"#);

/// Move down.
pub const ARROW_DOWN: &str = icon!(r#"<path d="M12 4v16M5 13l7 7 7-7"/>"#);

/// Move to the left of the page, in every language.
pub const ARROW_LEFT: &str = icon!(r#"<path d="M20 12H4M11 5l-7 7 7 7"/>"#);

/// Move to the right of the page, in every language.
pub const ARROW_RIGHT: &str = icon!(r#"<path d="M4 12h16M13 5l7 7-7 7"/>"#);

/// Larger: arrows that point out.
pub const LARGER: &str = icon!(r#"<path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7"/>"#);

/// Smaller: arrows that point in.
pub const SMALLER: &str = icon!(r#"<path d="M20 10h-6V4M14 10l7-7M4 14h6v6M10 14l-7 7"/>"#);

/// Turn clockwise.
pub const ROTATE: &str = icon!(r#"<path d="M20 12a8 8 0 1 1-2.3-5.7"/><path d="M20 3v5h-5"/>"#);

/// Bring to front: the filled sheet is on top.
pub const TO_FRONT: &str = icon!(
    r#"<path d="M9 5V3h12v12h-2"/><rect x="3" y="9" width="12" height="12" fill="currentColor"/>"#
);

/// Send to back: the filled sheet is behind.
pub const TO_BACK: &str = icon!(
    r#"<path d="M9 5V3h12v12h-2z" fill="currentColor"/><rect x="3" y="9" width="12" height="12"/>"#
);

/// A bin.
pub const DELETE: &str = icon!(r#"<path d="M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14M10 11v6M14 11v6"/>"#);

/// Undo: an arrow that turns back.
pub const UNDO: &str = icon!(r#"<path d="M9 14L4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>"#);

/// Redo: an arrow that turns forward.
pub const REDO: &str = icon!(r#"<path d="M15 14l5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>"#);

/// Save as a picture.
pub const PICTURE: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 16l-5-5-9 9"/>"#
);

/// Start or resume the show.
pub const PLAY: &str = icon!(r#"<polygon points="7 4 20 12 7 20" fill="currentColor"/>"#);

/// Pause the show.
pub const PAUSE: &str = icon!(r#"<path d="M8 5v14M16 5v14" stroke-width="3"/>"#);

/// End the show.
pub const STOP: &str =
    icon!(r#"<rect x="5" y="5" width="14" height="14" rx="1.5" fill="currentColor"/>"#);

/// Black screen.
pub const SCREEN_BLACK: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="13" rx="1.5" fill="currentColor"/><path d="M8 21h8"/>"#
);

/// White screen.
pub const SCREEN_WHITE: &str =
    icon!(r#"<rect x="3" y="4" width="18" height="13" rx="1.5"/><path d="M8 21h8"/>"#);

/// Full screen: four corners.
pub const FULLSCREEN: &str = icon!(r#"<path d="M4 9V4h5M15 4h5v5M20 15v5h-5M9 20H4v-5"/>"#);

/// Add a slide.
pub const ADD_SLIDE: &str =
    icon!(r#"<rect x="3" y="5" width="18" height="14" rx="1.5"/><path d="M12 9v6M9 12h6"/>"#);

/// Two sheets.
pub const DUPLICATE: &str =
    icon!(r#"<rect x="8" y="8" width="13" height="13" rx="1.5"/><path d="M4 16H3V3h13v1"/>"#);

/// Shown: an eye.
pub const EYE: &str = icon!(
    r#"<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>"#
);

/// Hidden: a crossed-out eye.
pub const EYE_OFF: &str = icon!(
    r#"<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/><path d="M3 3l18 18"/>"#
);

/// Zoom in: a magnifier with a plus.
pub const ZOOM_IN: &str = icon!(
    r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21M10.5 7.5v6M7.5 10.5h6"/>"#
);

/// Zoom out: a magnifier with a minus.
pub const ZOOM_OUT: &str =
    icon!(r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21M7.5 10.5h6"/>"#);

/// Fit the page: a page inside four corners.
pub const FIT_PAGE: &str = icon!(
    r#"<path d="M3 8V3h5M16 3h5v5M21 16v5h-5M8 21H3v-5"/><rect x="8" y="7" width="8" height="10" rx="1"/>"#
);

/// Bold letters: a B.
pub const BOLD: &str = icon!(
    r#"<path d="M7 5h6a3.5 3.5 0 0 1 0 7H7zM7 12h7a3.5 3.5 0 0 1 0 7H7z" stroke-width="2.6"/>"#
);

/// Italic letters: a leaning I.
pub const ITALIC: &str = icon!(r#"<path d="M10 5h8M6 19h8M14 5l-4 14"/>"#);

/// Underlined letters: a U on a line.
pub const UNDERLINE: &str = icon!(r#"<path d="M7 4v7a5 5 0 0 0 10 0V4M6 20h12"/>"#);

/// Larger text: an A with a plus.
pub const TEXT_LARGER: &str = icon!(r#"<path d="M3 19l6-14 6 14M5.2 14h7.6M19 4v6M16 7h6"/>"#);

/// Smaller text: an A with a minus.
pub const TEXT_SMALLER: &str = icon!(r#"<path d="M5 19l5-11 5 11M6.8 15h6.4M16 7h6"/>"#);

/// Lines that start on the left.
pub const ALIGN_LEFT: &str = icon!(r#"<path d="M4 6h16M4 10h10M4 14h16M4 18h10"/>"#);

/// Lines in the middle.
pub const ALIGN_CENTER: &str = icon!(r#"<path d="M4 6h16M7 10h10M4 14h16M7 18h10"/>"#);

/// Lines that end on the right.
pub const ALIGN_RIGHT: &str = icon!(r#"<path d="M4 6h16M10 10h10M4 14h16M10 18h10"/>"#);

/// Lines as wide as the text box.
pub const JUSTIFY: &str = icon!(r#"<path d="M4 6h16M4 10h16M4 14h16M4 18h16"/>"#);

/// No colour: a crossed out circle.
pub const NONE: &str = icon!(r#"<circle cx="12" cy="12" r="8"/><path d="M6.4 17.6L17.6 6.4"/>"#);

/// A line in dashes.
pub const DASHED: &str = icon!(r#"<path d="M3 12h4M10 12h4M17 12h4"/>"#);

/// Black or white, by what is under it.
pub const AUTO: &str = icon!(
    r#"<circle cx="12" cy="12" r="8"/><path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor"/>"#
);

/// Two shapes, both ticked: select more than one.
pub const SELECT_SEVERAL: &str =
    icon!(r#"<path d="M3 3h11v11H3zM18 9h3v12H9v-3M6 8.5l2 2 3.5-4"/>"#);

/// Text that runs from left to right: a paragraph mark over an arrow.
pub const LEFT_TO_RIGHT: &str =
    icon!(r#"<path d="M17 4H9.5a3.5 3.5 0 0 0 0 7H11M11 4v11M15 4v11M4 19h16M17 16l3 3-3 3"/>"#);

/// Text that runs from right to left.
pub const RIGHT_TO_LEFT: &str =
    icon!(r#"<path d="M17 4H9.5a3.5 3.5 0 0 0 0 7H11M11 4v11M15 4v11M4 19h16M7 16l-3 3 3 3"/>"#);

/// Lines with a dot before each.
pub const BULLETS: &str =
    icon!(r#"<path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01"/>"#);

/// Lines with a number before each.
pub const NUMBERS: &str = icon!(
    r#"<path d="M11 6h9M11 12h9M11 18h9M4 5l1.5-1v5M4 14.5c1-1.5 3-1 3 .2C7 16 4 17.5 4 19h3"/>"#
);

/// Every icon, for tests that check the set stays well-formed.
pub const ALL: [&str; 66] = [
    AUTO,
    SELECT_SEVERAL,
    DASHED,
    CHECK,
    SAVE,
    EDIT,
    THEME,
    LANGUAGE,
    SAVED_DEVICE,
    BROWSER,
    UNSAVED,
    RETRY_DOWNLOAD,
    QUEUE,
    NEXT,
    DOWNLOAD,
    CANCEL,
    LAUNCHER,
    CLOCK,
    UNLOCKED,
    CLOUD_OFF,
    RECT,
    ROUNDED,
    ELLIPSE,
    DIAMOND,
    TEXT,
    CONNECT,
    ARROW_UP,
    ARROW_DOWN,
    ARROW_LEFT,
    ARROW_RIGHT,
    LARGER,
    SMALLER,
    ROTATE,
    TO_FRONT,
    TO_BACK,
    DELETE,
    UNDO,
    REDO,
    PICTURE,
    PLAY,
    PAUSE,
    STOP,
    SCREEN_BLACK,
    SCREEN_WHITE,
    FULLSCREEN,
    ADD_SLIDE,
    DUPLICATE,
    EYE,
    EYE_OFF,
    ZOOM_IN,
    ZOOM_OUT,
    FIT_PAGE,
    BOLD,
    ITALIC,
    UNDERLINE,
    TEXT_LARGER,
    TEXT_SMALLER,
    ALIGN_LEFT,
    ALIGN_CENTER,
    ALIGN_RIGHT,
    JUSTIFY,
    NONE,
    LEFT_TO_RIGHT,
    RIGHT_TO_LEFT,
    BULLETS,
    NUMBERS,
];

/// Add: a plus sign.
pub const ADD: &str =
    icon!(r#"<line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/>"#);

/// Locked: a closed padlock.
pub const LOCKED: &str = icon!(
    r#"<rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>"#
);

/// Rows: a table with one row filled.
pub const ROWS: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.5h18v5H3z" fill="currentColor"/>"#
);

/// Columns: a table with one column filled.
pub const COLUMNS: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4h6v16H9z" fill="currentColor"/>"#
);

/// Filter: a funnel.
pub const FILTER: &str = icon!(r#"<polygon points="3 4 21 4 14 12.5 14 20 10 18 10 12.5 3 4"/>"#);

/// Sum: a sigma.
pub const SUM: &str = icon!(r#"<polyline points="18 7 18 4 6 4 13 12 6 20 18 20 18 17"/>"#);

/// Mail merge: an envelope before a second one.
pub const LETTERS: &str = icon!(
    r#"<rect x="2" y="8" width="16" height="12" rx="2"/><polyline points="2 10 10 15.5 18 10"/><path d="M6 4h14a2 2 0 0 1 2 2v9"/>"#
);

/// PivotTable: a table with its headings filled.
pub const PIVOT: &str = icon!(
    r#"<rect x="3" y="3" width="18" height="18" rx="2"/><line x1="9" y1="3" x2="9" y2="21"/><line x1="3" y1="9" x2="21" y2="9"/><path d="M9 3h10a2 2 0 0 1 2 2v4H9z" fill="currentColor"/>"#
);

/// Slide layout: a slide with a title and two parts.
pub const LAYOUT: &str = icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><line x1="7" y1="8" x2="17" y2="8"/><rect x="6.5" y="11.5" width="4.5" height="5"/><rect x="13" y="11.5" width="4.5" height="5"/>"#
);

/// Form: a page with a line to fill in and a ticked box.
pub const FORM: &str = icon!(
    r#"<rect x="4" y="3" width="16" height="18" rx="2"/><line x1="8" y1="8" x2="16" y2="8"/><rect x="8" y="12" width="5" height="5"/><polyline points="9.2 14.4 10.3 15.5 14.5 11"/>"#
);
