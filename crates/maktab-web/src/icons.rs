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

/// Every icon, for tests that check the set stays well-formed.
pub const ALL: [&str; 17] = [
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
];
