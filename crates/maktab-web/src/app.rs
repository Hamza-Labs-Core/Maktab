//! Leptos 0.8 CSR bilingual shell for the Maktab workspace, in the Maktab design language:
//! a 40px title bar (suite switcher, Ctrl+K command field, theme and language toggles)
//! over the document toolbar, workspace and status bar.
//!
//! Zero engine crates are linked here: the shell owns locale, accessibility landmarks,
//! keyboard/IME dispatch, local file picking/saving, and crash-recovery UX.

use crate::a11y::{FocusTarget, Landmark, LivePoliteness};
use crate::audience_view::{opener_locale, request_fullscreen, AudienceView};
use crate::browser::{
    may_open_picker, picked, picker, picker_error, picker_result, save_to_handle, suggested_name,
    Candidate, Downloads, Reading, MAX_QUEUE,
};
use crate::commands::{
    dispatch_keyboard_shortcut, is_command_enabled, palette_matches, save_block, shortcut_key,
    shortcut_label, step_key, CommandContext, CommandId, KeyEventInput, SaveBlock,
};
use crate::files::{sanitize_download_name, PickerMode, SaveDestination, SaveOutcome};
use crate::font_cache::PackSource;
use crate::graphemes::{typed_surface_change, GraphemeIndex, Snap};
use crate::icons;
use crate::jadawel::formula_bar::FormulaBarState;
use crate::jadawel::grid::JadawelGridState;
use crate::jadawel::queue::{Dropped, SheetEffect, SheetInput};
use crate::jadawel::semantics::{
    announce_active_cell, announce_recalc_status, sheet_dropped, sheet_edit_refusal,
    sheet_save_refusal, stale_reason_text,
};
use crate::jadawel::views::{
    focus_by_id, input_by_id, sheet_key, JadawelWorkspaceView, SheetViewActions,
};
use crate::jadawel::{a1_address, local_civil_date};
use crate::locale::{
    format_localized_count, isolate_bidi_text, sanitize_display_filename, split_filename, Locale,
    LocaleStrings,
};
use crate::nosos::document::Notice;
use crate::nosos::semantics::{self, Mode};
use crate::nosos::toolbar::RichToolbar;
use crate::nosos::{DraftReview, RichEditor, RichOverlay};
use crate::overlay::{is_rtl_text, Outcome, Reconciler};
use crate::recovery::DocSource;
use crate::rosoom::keys::HeldKey;
use crate::rosoom::outline::nudge_node;
use crate::rosoom::RosoomEditorState;
use crate::scene::{
    acts_on_selected, arrow_nudge_delta, count_other_edits, LeftText, Steps, TextDraft, WaitingText,
};
use crate::scene_format::has_begun;
use crate::scene_views::{
    drop_left_text, finger_place, focus_line_handle, is_in_scene_text, slide_size, text_is_drawn,
    InlineAudienceView, PresenterConsoleView, RosoomEditorView, SceneCanvasOverlays, SceneSurface,
    Shara2e7EditorView,
};
use crate::session::{InMemorySessionPort, Phase, PreparedSave, Route, SessionSupervisor};
use crate::shara2e7::audience::{is_audience_fragment, AudienceHandshake, AUDIENCE_FRAGMENT};
use crate::shara2e7::format::is_letter_style;
use crate::shara2e7::picture::shown_long_edge;
use crate::shara2e7::presenter::{BlankMode, PresentKeyAction};
use crate::shara2e7::slides::nudge_shape;
use crate::shara2e7::Shara2e7EditorState;
use crate::shell_views::{
    AppGridView, CommandPaletteView, EngineBarActions, EngineBarView, PaletteAction, PaletteItem,
    QueuedFilesView, SideRailView, StatusBarView, SuiteMenuView,
};
use crate::small::distance;
use crate::step_keys;
use crate::studio::{self, Act, Effect as StudioEffect, Place, StudioState};
use crate::studio_views::{icon_of, MarkLayer, StudioPanel};
use crate::suite::SuiteApp;
use crate::supervisor::{EngineStatus, StudioTopic};
use crate::theme::{Theme, THEME_STORAGE_KEY};
use crate::tooltip::{self, tip};
use crate::wathaeq::search::WathaeqSearchState;
use crate::wathaeq::semantics::{format_page_position, PdfSemanticsStore};
use crate::wathaeq::viewer::{PageFailed, PageNavOutcome, SummaryFollowup, WathaeqViewerState};
use crate::wathaeq::views::{PdfOverlayView, WathaeqViewActions, WathaeqViewerView};
use crate::worker_host::{
    EngineEvent, EngineHost, EngineView, PdfHostEvent, SceneHostEvent, SheetHostEvent,
    StudioHostEvent, CANVAS_ID, SEMANTICS_ID, SHARP_ID,
};
use js_sys::{Array, Date, Object, Reflect, Uint8Array};
use leptos::ev;
use leptos::html::{Button, Input, Section, Textarea};
use leptos::prelude::*;
use maktab_protocol::web::frame::{CommandFamily, PdfEdit, PixelMode};
use maktab_protocol::web::pdf::UnlockInput;
use maktab_protocol::web::scene::{
    AudienceEvent, SceneFallbackReason, SceneOp, ScenePoint, SceneTarget,
};
use maktab_protocol::web::studio::{GridArea, StudioAsk};
use maktab_protocol::web::{
    LocalFormat, WebEngine, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE,
};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::spawn_local;
use web_sys::{KeyboardEvent, MessageChannel, MessageEvent};
use zeroize::Zeroize;

/// Detect browser language tags from `window.navigator.languages`.
fn browser_languages() -> Vec<String> {
    let Some(win) = web_sys::window() else {
        return Vec::new();
    };
    let langs = win.navigator().languages();
    langs.iter().filter_map(|v| v.as_string()).collect()
}

/// Apply `lang` and `dir` attributes to the root `<html>` element before paint and on toggle.
fn apply_document_locale(locale: Locale) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        if let Some(root) = doc.document_element() {
            let _ = root.set_attribute("lang", locale.as_str());
            let _ = root.set_attribute("dir", locale.dir().as_str());
        }
    }
}

/// Read the stored theme choice and the system preference, then resolve the start theme.
fn initial_theme() -> Theme {
    let Some(win) = web_sys::window() else {
        return Theme::default();
    };
    let stored = win
        .local_storage()
        .ok()
        .flatten()
        .and_then(|store| store.get_item(THEME_STORAGE_KEY).ok().flatten());
    let prefers_light = win
        .match_media("(prefers-color-scheme: light)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches());
    Theme::resolve(stored.as_deref(), prefers_light)
}

/// Apply the chrome theme to `<html data-theme>`.
fn apply_document_theme(theme: Theme) {
    if let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = root.set_attribute("data-theme", theme.as_str());
    }
}

/// Remember an explicit theme choice for the next visit (best effort).
fn store_theme(theme: Theme) {
    if let Some(store) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = store.set_item(THEME_STORAGE_KEY, theme.as_str());
    }
}

const SVG_CHEVRON: &str = r#"<svg class="tb-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="6 9 12 15 18 9"/></svg>"#;
const SVG_SEARCH: &str = r#"<svg class="tb-search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><line x1="21" y1="21" x2="16.65" y2="16.65"/></svg>"#;
const SVG_UPLOAD: &str = r#"<svg class="icon-upload" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>"#;
const SVG_DROP_DOC: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="12" y1="18" x2="12" y2="12"/><polyline points="9 15 12 12 15 15"/></svg>"#;

fn default_app_filename(engine: WebEngine) -> &'static str {
    match engine {
        WebEngine::Wathaeq => "Document.pdf",
        WebEngine::Nosos => "Untitled.docx",
        WebEngine::Jadawel => "Sheet1.csv",
        WebEngine::Shara2e7 => "Deck.pptx",
        WebEngine::Rosoom => "Diagram.mktb",
    }
}

/// Put `text` into a plain text surface. Typed text is there already, so nothing is
/// written and the browser's undo history stays. A change the user asked for goes in
/// as typing over the changed range, so undo can take it back. Anything else, such as
/// another document, replaces the value and with it the history.
fn write_surface(area: &web_sys::HtmlTextAreaElement, text: &str, undoable: bool) {
    let old = area.value();
    if old == text {
        return;
    }
    // Typing goes to whatever has focus: only the surface itself takes it, never a
    // field the user moved to meanwhile.
    let element: &web_sys::Element = area.as_ref();
    let focused = document()
        .active_element()
        .is_some_and(|active| &active == element);
    if undoable {
        if let Some((start, end, insert)) = typed_surface_change(&old, text, focused) {
            let _ = area.set_selection_range(start, end);
            let typed = document()
                .dyn_into::<web_sys::HtmlDocument>()
                .ok()
                .and_then(|doc| {
                    doc.exec_command_with_show_ui_and_value("insertText", false, &insert)
                        .ok()
                })
                .unwrap_or(false);
            if typed && area.value() == text {
                return;
            }
        }
    }
    area.set_value(text);
}

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn now_ms() -> u64 {
    Date::now().max(0.0) as u64
}

fn random_nonce_16() -> Option<[u8; 16]> {
    let mut nonce = [0u8; 16];
    let ok = web_sys::window()
        .and_then(|w| w.crypto().ok())
        .is_some_and(|c| c.get_random_values_with_u8_array(&mut nonce).is_ok());
    ok.then_some(nonce)
}

fn post_audience_init(popup: &web_sys::Window, origin: &str, nonce_hex: &str) {
    let msg = Object::new();
    let _ = Reflect::set(&msg, &"type".into(), &"maktab-audience-init".into());
    let _ = Reflect::set(&msg, &"nonce".into(), &nonce_hex.into());
    let _ = popup.post_message(&msg, origin);
}

/// True when a focused button or link would take Enter or Space itself.
fn is_pressable_target(ev: &KeyboardEvent) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|el| {
            el.closest("button, a[href], summary")
                .ok()
                .flatten()
                .is_some()
        })
}

fn is_text_entry_target(ev: &KeyboardEvent) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|el| {
            let tag = el.tag_name();
            tag.eq_ignore_ascii_case("INPUT")
                || tag.eq_ignore_ascii_case("TEXTAREA")
                || tag.eq_ignore_ascii_case("SELECT")
        })
}

/// Points at one text of the catalog.
type Pick = fn(&LocaleStrings) -> &String;

/// One text of the catalog in the current language. A field taken out of a copy of the
/// catalog would copy all of it, and leave the code to drop the rest at every place that
/// says something.
#[inline(never)]
fn text_now(strings: Memo<LocaleStrings>, pick: Pick) -> String {
    strings.with_untracked(|s| pick(s).clone())
}

/// Like [`text_now`], and whoever asks is run again when the language changes.
#[inline(never)]
fn text_live(strings: Memo<LocaleStrings>, pick: Pick) -> String {
    strings.with(|s| pick(s).clone())
}

/// Whether an edit of a slide or diagram could be sent.
type SceneSent = Result<(), WebErrorCode>;

/// Say `msg` to a screen reader, at once when it is `urgent`, and show it.
#[inline(never)]
fn announce(
    live: WriteSignal<String>,
    assertive: WriteSignal<bool>,
    toast: WriteSignal<Option<String>>,
    msg: String,
    urgent: bool,
) {
    live.set(msg.clone());
    assertive.set(urgent);
    toast.set(Some(msg));
}

/// Why a file that was chosen does not open.
#[derive(Clone, Copy, PartialEq)]
enum LeftOut {
    Unusable,
    /// The browser refuses to read it, for example because it changed on the disk.
    Unreadable,
    NoRoom,
    Twice,
    Cancelled,
}

impl From<WebErrorCode> for LeftOut {
    fn from(code: WebErrorCode) -> Self {
        match code {
            WebErrorCode::Cancelled => Self::Cancelled,
            WebErrorCode::Permission => Self::Unreadable,
            _ => Self::Unusable,
        }
    }
}

/// These files in a message. Of many only the first are named.
fn name_files(names: &[String]) -> String {
    const NAMED: usize = 5;
    let mut shown: Vec<_> = names
        .iter()
        .take(NAMED)
        .map(|n| isolate_bidi_text(n))
        .collect();
    if names.len() > NAMED {
        shown.push(format!("+{}", names.len() - NAMED));
    }
    shown.join(" \u{b7} ")
}

/// A value on the page that follows the state. The view code behind it is built once for
/// every kind of value, not once for every place, which keeps the launcher small.
///
/// Use it for a single text or attribute, not for a closure that returns a whole `view!`.
/// The launcher is built with `--cfg erase_components`: when such a closure runs again,
/// Leptos removes all attributes of its elements and sets them anew, also those that did
/// not change. An input in there can lose its text or its caret.
type Live<T> = Box<dyn Fn() -> T + Send + Sync>;

fn live<T>(value: impl Fn() -> T + Send + Sync + 'static) -> Live<T> {
    Box::new(value)
}

/// A closure that others call. It stays in one place for as long as the page is open, and
/// whoever calls it holds only where that is.
///
/// A closure that is `Copy` carries every signal it uses, and those of the closures it calls.
/// The palette had 600 of them in it that way, and each place that passed it on had the code
/// that copies them one by one. That was half of [`AppShell`].
///
/// Only for what is made once: it is never dropped.
fn keep<F: 'static>(closure: F) -> &'static F {
    Box::leak(Box::new(closure))
}

/// Root Leptos 0.8 CSR component for the anonymous Maktab web shell.
#[component]
pub fn AppShell() -> impl IntoView {
    let browser_prefs = browser_languages();
    let initial_supervisor =
        SessionSupervisor::mount(InMemorySessionPort::default(), None, &browser_prefs);
    let initial_locale = initial_supervisor.state().locale;
    apply_document_locale(initial_locale);
    let initial_theme_val = initial_theme();
    apply_document_theme(initial_theme_val);

    // Isolated same-origin `/#audience` display mounts ZERO launcher, editor, or notes DOM.
    let is_audience_window = web_sys::window()
        .and_then(|w| w.location().hash().ok())
        .is_some_and(|h| is_audience_fragment(&h));
    if is_audience_window {
        // The audience window speaks the language the presenter chose.
        let locale = opener_locale().unwrap_or(initial_locale);
        apply_document_locale(locale);
        return view! { <AudienceView locale=locale /> }.into_any();
    }

    let supervisor = StoredValue::new_local(initial_supervisor);
    let queue = StoredValue::new_local(VecDeque::<Candidate>::new());
    let active_handle = StoredValue::new_local(None::<JsValue>);
    let pending_index = StoredValue::new_local(None::<usize>);
    // Files that were chosen when none could be opened: another one was still being read, a
    // file saved, a word composed, or the user asked about unsaved edits.
    let chosen_meanwhile = StoredValue::new_local(Vec::<Candidate>::new());
    // Chosen files that do not open, and messages the next file would hide. Both are said
    // once no other file is about to open.
    let left_out = StoredValue::new(Vec::<(LeftOut, String)>::new());
    let unsaid = StoredValue::new(None::<(String, bool)>);
    let reading = Reading::new();
    let slow_read = reading.slow;
    // The picker for opening files is on the screen. That is no reason not to read or save.
    let picking = StoredValue::new(false);
    // The file the question about unsaved edits is about.
    let next_name = RwSignal::new(String::new());
    let downloads = Downloads::new();
    let busy = RwSignal::new(false);
    let queued = RwSignal::new(Vec::<String>::new());
    let closing = RwSignal::new(false);
    let editable = RwSignal::new(false);
    let binary_draft = RwSignal::new(false);
    let restart_failed = RwSignal::new(false);
    let (locale, set_locale) = signal(initial_locale);
    let (phase, set_phase) = signal(Phase::Empty);
    let (route, set_route) = signal(Route::Home);
    let (is_dirty, set_is_dirty) = signal(false);
    let (filename, set_filename) = signal(Option::<String>::None);
    let (editor_text, set_editor_text) = signal(String::new());
    let (is_composing, set_is_composing) = signal(false);
    // Native input reconciliation: one edit per committed composition, none for a
    // cancelled one. `text_rev` counts replacements of the committed editor text.
    let reconciler = StoredValue::new_local(Reconciler::new());
    let text_rev = StoredValue::new_local(0u32);
    // A text the plain surface is about to show because the user asked for it, so the
    // browser's undo keeps the change. Any other text is another document, with a new
    // history.
    let surface_undoable = StoredValue::new(None::<String>);
    // The shell is writing into the plain surface: its input events are its own.
    let surface_writing = StoredValue::new(false);
    let (is_dragover, set_is_dragover) = signal(false);
    let (has_dirty_prompt, set_has_dirty_prompt) = signal(false);
    let (toast_message, set_toast_message) = signal(Option::<String>::None);
    // A message that is seen in full although it interrupts nobody: the status bar cuts it
    // on a phone.
    let seen_message = RwSignal::new(None::<String>);
    let (status_live, set_status_live) = signal(String::new());
    let (status_assertive, set_status_assertive) = signal(false);
    let saved_on_device = RwSignal::new(false);
    // The engine worker of the active document. It is started lazily, on first open.
    let engine_view = RwSignal::new(EngineView::default());
    let engine_host = StoredValue::new_local(EngineHost::new(move |view| engine_view.set(view)));
    let engine_session = StoredValue::new_local(None::<[u8; 16]>);
    // A document the engine edits on its page. The engine writes the file, so edits are
    // followed by an export that the session keeps for saving.
    let rich = RichEditor::new(engine_host);
    // A composition that ended on text the user was not looking at. It is kept here
    // until the user decides what to do with it.
    let ime_draft = RwSignal::new(None::<String>);
    let export_pending = StoredValue::new_local(None::<u32>);
    // The revision the engine refused to write. It is not asked again for the same one,
    // unless someone presses Save.
    let export_refused = StoredValue::new_local(None::<u32>);
    // How often in a row the worker stopped while it had a file to write. After the second
    // time a file is written only for someone who asks: it would stop the editor again.
    const MAX_EXPORT_STOPS: u32 = 2;
    let export_stops = StoredValue::new_local(0u32);
    // The export that waits for a pause in the typing, and since when edits wait for it.
    let export_timer = StoredValue::new_local(None::<(TimeoutHandle, f64)>);
    let export_tick = RwSignal::new(0u32);
    // A save was asked for while the document could not be written yet: the last edit, or
    // the file the engine writes after it, is on its way. It goes on when that is there.
    let save_waits = RwSignal::new(false);
    let save_waited = StoredValue::new(false);
    // What was kept beside the document when it was asked for. Text that comes to it later was
    // typed before the save was made, and is not in the file.
    let save_kept = StoredValue::new(None::<String>);
    // A document that opens gets the keyboard once it can be typed in, unless something else
    // took it since. This had it when it was opened.
    // ZIP part names are uncompressed even if the XML is compressed. Defer focus
    // for possible signatures/protection. Only the engine decides editability.
    let needs_excel_copy = RwSignal::new(false);
    let check_word = RwSignal::new(false);
    let word_pending = move || check_word.get() && engine_view.get().opening;
    let greeting = StoredValue::new_local(None::<(Option<web_sys::Element>, bool)>);
    // Saves that failed while a later one was still on its way. The user is told with it.
    let failed_before = StoredValue::new(Vec::<LocalFormat>::new());
    let engine_saved = RwSignal::new(true);
    // Why the engine did not write the edited document, until it does.
    let save_refused = RwSignal::new(None::<WebErrorCode>);
    let worker_content_changed = move |dirty: bool| {
        let mut sup = supervisor.write_value();
        sup.worker_content_changed(dirty);
        set_is_dirty.set(sup.has_unsaved());
    };
    let is_pdf_document = RwSignal::new(false);
    let is_rosoom_document = RwSignal::new(false);
    let is_shara2e7_document = RwSignal::new(false);
    let rosoom_state = RwSignal::new(RosoomEditorState::default());
    let shara2e7_state = RwSignal::new(Shara2e7EditorState::default());
    let present_elapsed_ms = RwSignal::new(0u64);
    let studio = RwSignal::new(StudioState::default());
    let audience_popup = StoredValue::new_local(None::<web_sys::Window>);
    let audience_handshake = StoredValue::new_local(None::<AudienceHandshake>);
    let pdf_viewer = RwSignal::new(WathaeqViewerState::default());
    let pdf_search = RwSignal::new(WathaeqSearchState::default());
    let pdf_semantics = RwSignal::new(PdfSemanticsStore::default());
    let pdf_page_input = RwSignal::new(String::new());
    let pdf_page_live = RwSignal::new(String::new());
    let pdf_unlock_value = RwSignal::new(String::new());
    let scrub_pdf_unlock_value = move || {
        pdf_unlock_value.update(|buf| {
            buf.zeroize();
            buf.clear();
        });
    };
    let pdf_edit_pending = RwSignal::new(false);
    let is_sheet_document = RwSignal::new(false);
    let sheet_grid = RwSignal::new(JadawelGridState::default());
    let sheet_formula = RwSignal::new(FormulaBarState::default());
    let sheet_name_input = RwSignal::new(String::from("A1"));
    let sheet_zoom_input = RwSignal::new(String::from("100%"));
    let sheet_live = RwSignal::new(String::new());
    let theme = RwSignal::new(initial_theme_val);
    let switcher_open = RwSignal::new(false);
    let palette_open = RwSignal::new(false);
    let palette_query = RwSignal::new(String::new());
    let palette_index = RwSignal::new(0_usize);
    let engine_panel_ref = NodeRef::<Section>::new();
    let command_field_ref = NodeRef::<Button>::new();
    let switcher_button_ref = NodeRef::<Button>::new();
    let strings = Memo::new(move |_| LocaleStrings::load(locale.get()));
    let file_input_ref = NodeRef::<Input>::new();
    let editor_ref = NodeRef::<Textarea>::new();
    let cancel_ref = NodeRef::<Button>::new();
    let restart_ref = NodeRef::<Button>::new();
    let recovery_save_ref = NodeRef::<Button>::new();
    let invoker = StoredValue::new_local(None::<web_sys::HtmlElement>);

    tooltip::install();
    Effect::new(move |_| {
        apply_document_locale(locale.get());
        // The columns beside the canvas change sides, and are not equally wide.
        engine_host.get_value().may_have_moved();
    });
    Effect::new(move |_| apply_document_theme(theme.get()));
    Effect::new(move |_| {
        if palette_open.get() {
            request_animation_frame(move || {
                focus_by_id("commandInput");
            });
        }
    });
    Effect::new(move |_| {
        if has_dirty_prompt.get() {
            if let Some(button) = cancel_ref.get() {
                let _ = button.focus();
            }
        } else if phase.get() == Phase::Recovering {
            let target = if restart_failed.get() {
                recovery_save_ref.get()
            } else {
                restart_ref.get()
            };
            if let Some(button) = target {
                let _ = button.focus();
            }
        }
    });
    let remember_focus = move || {
        invoker.set_value(
            document()
                .active_element()
                .and_then(|el| el.dyn_into().ok()),
        );
    };
    // Pointer clicks do not focus buttons consistently across browsers.
    let remember_button = move |ev: &ev::MouseEvent| {
        invoker.set_value(
            ev.target()
                .and_then(|el| el.dyn_into::<web_sys::Element>().ok())
                .and_then(|el| el.closest("button, a").ok().flatten())
                .and_then(|el| el.dyn_into().ok()),
        );
    };
    let restore_focus = keep(move || {
        let previous = invoker.write_value().take();
        let at_call = document().active_element();
        request_animation_frame(move || {
            if has_dirty_prompt.get_untracked() || phase.get_untracked() == Phase::Recovering {
                return;
            }
            // The user went on before this frame, for example into the Name Box: the focus
            // stays where they put it, and their next key goes there.
            let moved_on = document().active_element().is_some_and(|el| {
                el.is_connected()
                    && el
                        .dyn_ref::<web_sys::HtmlElement>()
                        .is_some_and(|h| h.offset_width() > 0)
                    && at_call.as_ref().is_none_or(|before| el != *before)
                    && document().body().is_none_or(|body| {
                        let body: &web_sys::Element = &body;
                        el != *body
                    })
            });
            if moved_on {
                return;
            }
            if let Some(control) = previous.filter(|el| el.is_connected() && el.offset_width() > 0)
            {
                let _ = control.focus();
                if control.matches(":focus").unwrap_or(false) {
                    return;
                }
            }
            let view = engine_view.get_untracked();
            if untrack(word_pending) || (view.rich && rich.waits_for_tap()) {
                return;
            }
            let id = if filename.with_untracked(Option::is_some) {
                if is_sheet_document.get_untracked() {
                    "jadawelGrid"
                } else {
                    semantics::textbox_id(view.rich)
                }
            } else {
                "btnOpenTop"
            };
            if let Some(target) = document()
                .get_element_by_id(id)
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = target.focus();
            }
        });
    });
    let say_as = keep(move |msg: String, urgent: bool| {
        announce(
            set_status_live,
            set_status_assertive,
            set_toast_message,
            msg,
            urgent,
        );
    });
    let announce_error = keep(move |msg: String| say_as(msg, true));
    let say = move |pick: Pick| announce_error(text_now(strings, pick));
    // A save that succeeded. Text a document keeps for review is not in the file.
    let say_saved = move |pick: Pick| {
        let mut said = text_now(strings, pick);
        // A Word document keeps it in `rich`, a plain note in `ime_draft`.
        let left_out = [rich.draft, ime_draft]
            .iter()
            .any(|draft| draft.with_untracked(Option::is_some));
        if left_out {
            said.push_str(". ");
            said.push_str(&text_now(strings, |s| &s.save_without_draft));
        }
        announce(
            set_status_live,
            set_status_assertive,
            set_toast_message,
            said,
            // In the status bar alone it is small, and cut on a phone.
            left_out,
        );
    };
    let say_offered = keep(move || say_saved(|s| &s.toast_download_offered));
    // Ask before a save. The browser can stop showing such questions, and then it answers
    // no by itself: without a word, saving would just do nothing.
    let agreed = move |ask: &str| {
        let yes = web_sys::window().and_then(|w| w.confirm_with_message(ask).ok()) == Some(true);
        if !yes {
            say(|s| &s.save_not_made);
        }
        yes
    };
    let render_pdf_tiles = keep(move || {
        let mut tiles = Vec::new();
        let mut cw = 640u32;
        let mut ch = 480u32;
        let mut announcement = None;
        let loc = locale.get_untracked();
        pdf_viewer.update(|viewer| {
            viewer.dpr = web_sys::window()
                .map_or(1.0, |w| w.device_pixel_ratio())
                .clamp(1.0, 3.0);
            if viewer.is_locked() || viewer.total_pages() == 0 {
                return;
            }
            // Keep ordinary pages together and retain the bounded tile planner for scans.
            viewer.viewport_w = (1024.0 * viewer.dpr).min(2048.0) as u32;
            viewer.viewport_h = (1280.0 * viewer.dpr).min(2048.0) as u32;
            let (pw, ph) = viewer.active_page_device_size();
            cw = viewer.viewport_w.min(pw).max(1);
            ch = viewer.viewport_h.min(ph).max(1);
            viewer.pan_by(0, 0);
            viewer.page_failed = None;
            tiles = viewer.plan_active_tiles();
            viewer.append_thumbnails(&mut tiles);
            if let (Some(idx), Some(page)) = (viewer.active_page_index(), viewer.active_page()) {
                announcement = Some(format_page_position(
                    loc,
                    (idx + 1) as u32,
                    viewer.total_pages(),
                    &page.label,
                ));
            }
        });
        if let Some(msg) = announcement {
            pdf_page_live.set(msg);
        }
        if !tiles.is_empty() {
            pdf_viewer.with_untracked(crate::wathaeq::views::mount_previews);
            engine_host.get_value().pdf_render_tiles(tiles, cw, ch);
        }
    });
    let is_element_focused = |id: &str| -> bool {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|el| el.id() == id)
    };
    let handle_page_nav = keep(move |outcome: PageNavOutcome| match outcome {
        PageNavOutcome::Selected(idx) => {
            pdf_page_input.set(format_localized_count(locale.get_untracked(), idx + 1));
            pdf_viewer.update(|v| {
                v.thumbnail_start = idx.saturating_sub(2).min(v.pages().len().saturating_sub(9));
            });
            request_animation_frame(move || {
                if !is_pdf_document.get_untracked() {
                    return;
                }
                if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                    if let Ok(Some(item)) = doc.query_selector("#pdfOrganizerList .active") {
                        item.scroll_into_view();
                    }
                    if let Some(panel) = doc.get_element_by_id("enginePanel") {
                        panel.set_scroll_top(0);
                        panel.set_scroll_left(0);
                    }
                }
                render_pdf_tiles();
            });
        }
        PageNavOutcome::NeedPageMeta(idx) => {
            engine_host.get_value().pdf_page_meta(idx as u32);
        }
        PageNavOutcome::Unchanged => {}
    });
    engine_host
        .get_value()
        .set_pdf_listener(move |event| match event {
            PdfHostEvent::Document(summary) => {
                worker_content_changed(summary.dirty);
                if pdf_viewer.with_untracked(|viewer| viewer.is_recropped(&summary)) {
                    // What was found is somewhere else on these pages now.
                    pdf_search.update(|search| search.on_results(Default::default()));
                }
                let followup = pdf_viewer
                    .try_update(|viewer| viewer.on_summary(summary))
                    .unwrap_or(SummaryFollowup::None);
                match followup {
                    SummaryFollowup::NeedPageMetaBySlot(slot) => {
                        // Keep `pdf_edit_pending` armed until the by-slot lookup resolves
                        // the moved page's new index (or fails).
                        engine_host.get_value().pdf_page_meta_by_slot(slot);
                    }
                    SummaryFollowup::NeedPageMeta(idx) => {
                        pdf_edit_pending.set(false);
                        engine_host.get_value().pdf_page_meta(idx as u32);
                        // The page shown until the answer arrives.
                        render_pdf_tiles();
                    }
                    SummaryFollowup::None => {
                        pdf_edit_pending.set(false);
                        // Never replace a page number the user is typing.
                        if !is_element_focused("pdfPageInput") {
                            if let Some(idx) =
                                pdf_viewer.with_untracked(WathaeqViewerState::active_page_index)
                            {
                                pdf_page_input
                                    .set(format_localized_count(locale.get_untracked(), idx + 1));
                            }
                        }
                        // Render tiles for every Wathaeq session, including blank launcher docs
                        // (which keep `is_pdf_document == false` for `#editorSurface` while
                        // presenting frames exclusively through bounded PDF tiles).
                        render_pdf_tiles();
                    }
                }
            }
            PdfHostEvent::InspectFailed(_) => {
                pdf_viewer.update_untracked(|v| v.steps.clear());
                pdf_edit_pending.set(false);
            }
            PdfHostEvent::PageMeta { index, page } => {
                let (selected, still_resolving) = pdf_viewer
                    .try_update(|viewer| {
                        let selected = viewer.on_page_meta(index as usize, page);
                        (selected, viewer.pending_page_slot.is_some())
                    })
                    .unwrap_or((false, false));
                if !still_resolving {
                    pdf_edit_pending.set(false);
                }
                if selected {
                    pdf_page_input.set(format_localized_count(
                        locale.get_untracked(),
                        index as usize + 1,
                    ));
                    render_pdf_tiles();
                }
            }
            PdfHostEvent::PageMetaFailed(_) => {
                pdf_edit_pending.set(false);
                let outcome = pdf_viewer
                    .try_update(WathaeqViewerState::on_page_meta_failed)
                    .unwrap_or(PageNavOutcome::Unchanged);
                handle_page_nav(outcome);
            }
            PdfHostEvent::Search(results) => {
                let first_match = results
                    .matches
                    .first()
                    .map(|m| (m.slot, m.page_index as usize));
                pdf_search.update(|s| s.on_results(results));
                if let Some((slot, page_idx)) = first_match {
                    let changed = pdf_viewer.with_untracked(|v| v.active_slot != Some(slot));
                    if changed {
                        let outcome = pdf_viewer
                            .try_update(|v| {
                                if v.select_slot(slot) {
                                    PageNavOutcome::Selected(
                                        v.active_page_index().unwrap_or(page_idx),
                                    )
                                } else {
                                    v.select_page_index(page_idx)
                                }
                            })
                            .unwrap_or(PageNavOutcome::Unchanged);
                        handle_page_nav(outcome);
                    }
                }
            }
            PdfHostEvent::Patch(patch) => {
                if is_pdf_document.get_untracked() {
                    pdf_semantics.update(|store| store.apply_patch(&patch));
                }
            }
            PdfHostEvent::EditRejected(code) => {
                pdf_viewer.update_untracked(|v| v.steps.clear());
                pdf_edit_pending.set(false);
                // The file would be without the change the save was to come after.
                let save_lost = save_waits.get_untracked();
                save_waits.set(false);
                if code == WebErrorCode::Permission {
                    say(|s| &s.pdf_save_refused);
                } else if save_lost {
                    say(|s| &s.save_failed);
                }
            }
            PdfHostEvent::UnlockFailed(_) => {
                pdf_viewer.update(|v| v.password_error = true);
                say(|s| &s.pdf_password_wrong);
            }
            PdfHostEvent::TileCacheStats {
                live_bytes,
                peak_bytes,
                hits,
                tiles_drawn,
            } => {
                pdf_viewer
                    .update(|v| v.record_cache_stats(live_bytes, peak_bytes, hits, tiles_drawn));
            }
            PdfHostEvent::PageFailed { partly } => {
                pdf_viewer.update(|v| v.page_failed = Some(PageFailed { partly }));
            }
            PdfHostEvent::TileDiscarded => {
                pdf_viewer.update(WathaeqViewerState::record_stale_tile_discarded);
            }
            PdfHostEvent::Exported { format, bytes } => {
                let name = supervisor
                    .read_value()
                    .active_source()
                    .filter(|source| source.format == format)
                    .map(suggested_name)
                    .unwrap_or_else(|| format!("maktab-copy.{}", format.extension()));
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    say_offered();
                } else {
                    say(|s| &s.save_failed);
                }
            }
            PdfHostEvent::ExportFailed(code) => {
                if code == WebErrorCode::UnsafeExport || code == WebErrorCode::Permission {
                    pdf_viewer.update(|v| v.save_refused = true);
                    say(|s| &s.pdf_save_refused);
                } else {
                    say(|s| &s.save_failed);
                }
            }
            PdfHostEvent::WorkerRestarted => {
                pdf_edit_pending.set(false);
                pdf_viewer.update(WathaeqViewerState::on_worker_restarted);
                scrub_pdf_unlock_value();
            }
        });
    let focus_sheet_grid = move || focus_by_id("jadawelGrid");
    // The cell editor or the formula bar, if one of them has the focus.
    let focused_sheet_field = move || -> Option<web_sys::HtmlInputElement> {
        let active = web_sys::window()?.document()?.active_element()?;
        if matches!(
            active.id().as_str(),
            "sheetInlineEditor" | "sheetFormulaInput"
        ) {
            active.dyn_into().ok()
        } else {
            None
        }
    };
    // Put the draft in both fields now, not when the page is next drawn, so a key that
    // follows at once lands after it. `caret_end` puts the caret after it.
    let show_sheet_draft = keep(move |caret_end: bool| {
        let draft = sheet_formula.with_untracked(|f| f.draft.clone());
        for field in [
            input_by_id("sheetInlineEditor"),
            input_by_id("sheetFormulaInput"),
        ]
        .into_iter()
        .flatten()
        {
            if field.value() != draft {
                field.set_value(&draft);
            }
        }
        if caret_end {
            if let Some(field) = focused_sheet_field() {
                let end = draft.encode_utf16().count() as u32;
                let _ = field.set_selection_range(end, end);
            }
        }
    });
    // The cell editor takes the focus inside the key press that opens it, so the browser
    // gives it the text of that key, accent or input method, and of every key after it.
    let open_sheet_editor = move || {
        let Some(input) = input_by_id("sheetInlineEditor") else {
            return;
        };
        if let Some(wrap) = input.parent_element() {
            let _ = wrap.class_list().add_1("open");
        }
        if focused_sheet_field().is_some_and(|field| field.id() == "sheetInlineEditor") {
            return;
        }
        let _ = input.focus();
        show_sheet_draft(true);
    };
    let sync_sheet_viewport = keep(move || {
        let dark = theme.get_untracked() == Theme::Dark;
        let arabic = locale.get_untracked() == Locale::Ar;
        let canvas_size = document()
            .get_element_by_id(CANVAS_ID)
            .map(|el| {
                let rect = el.get_bounding_client_rect();
                (rect.width().round() as u32, rect.height().round() as u32)
            })
            .filter(|(w, h)| *w >= 64 && *h >= 64);
        let (view, at, zoom) = sheet_grid
            .try_update(|g| {
                g.dark = dark;
                g.arabic = arabic;
                if let Some((w, h)) = canvas_size {
                    g.viewport_w = w;
                    g.viewport_h = h;
                }
                (g.request_view(), g.active_cell(), g.zoom_percent())
            })
            .unwrap_or_else(|| {
                sheet_grid.with_untracked(|g| (None, g.active_cell(), g.zoom_percent()))
            });
        sheet_formula.update(|f| f.set_active_cell(at));
        if !is_element_focused("sheetNameBox") {
            sheet_name_input.set(a1_address(at.row.0, at.col.0));
        }
        if !is_element_focused("sheetZoomInput") {
            sheet_zoom_input.set(format!("{zoom}%"));
        }
        if let Some(view) = view {
            if !engine_host.get_value().sheet_sync_viewport(view) {
                sheet_grid.update(JadawelGridState::view_not_sent);
            }
        }
    });
    Effect::new(move |_| {
        let look = (theme.get() == Theme::Dark, locale.get() == Locale::Ar);
        if is_sheet_document.get_untracked()
            && sheet_grid.with_untracked(|g| (g.dark, g.arabic) != look)
        {
            sync_sheet_viewport();
        }
    });
    // The user is in another field, a dialog or a button, and stays there.
    let focus_is_elsewhere =
        move || !is_element_focused("jadawelGrid") && focused_sheet_field().is_none();
    let clipboard = keep(crate::jadawel::clipboard::GridClipboard::new(
        engine_host,
        sheet_grid,
        sheet_formula,
        strings,
        say_as,
    ));
    let run_sheet_effects = keep(move |effects: Vec<SheetEffect>| {
        let mut sync = false;
        let mut queue: std::collections::VecDeque<SheetEffect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                SheetEffect::Held => {}
                SheetEffect::Copy(id) => clipboard.read(id),
                SheetEffect::Sync => sync = true,
                SheetEffect::Ask(ask) => {
                    if !engine_host.get_value().sheet_navigate(ask) {
                        sheet_grid.update(JadawelGridState::forget_requests);
                    }
                }
                SheetEffect::AskClick(ask) => {
                    if !engine_host
                        .get_value()
                        .sheet_hit_test(ask.id, ask.viewport, ask.x, ask.y)
                    {
                        sheet_grid.update(JadawelGridState::forget_requests);
                    }
                }
                SheetEffect::Apply(edit) => {
                    if let Err(code) = engine_host.get_value().sheet_edit(edit.clone()) {
                        let reason =
                            strings.with_untracked(|s| sheet_edit_refusal(s, code, Some(&edit)));
                        let (pending, stalled) = engine_host.get_value().sheet_edit_state();
                        let room = engine_host.get_value().sheet_edit_room();
                        // Subtract Apply effects still sitting in this local queue so
                        // refilling after a refusal never exceeds supervisor capacity.
                        let queued_applies = queue
                            .iter()
                            .filter(|e| matches!(e, SheetEffect::Apply(_)))
                            .count();
                        let available_room = room.saturating_sub(queued_applies);
                        let mut dropped = Dropped::default();
                        let elsewhere = focus_is_elsewhere();
                        // Reconcile pending edit state immediately after a synchronous refusal
                        // and cancel any waiting export so Save/Export can never hang.
                        let follow_up = sheet_step(sheet_grid, sheet_formula, |g, f| {
                            dropped = g.on_refused(vec![edit]);
                            g.set_focus_elsewhere(elsewhere);
                            g.set_edit_room(available_room);
                            let mut out = Vec::new();
                            if g.set_edit_state(f, pending, stalled) {
                                out.push(SheetEffect::Sync);
                            }
                            out.extend(g.repeat_requests());
                            out.extend(g.run(f, local_civil_date()));
                            out
                        });
                        announce_error(strings.with_untracked(|s| {
                            format!(
                                "{} {}",
                                reason,
                                sheet_dropped(s, locale.get_untracked(), dropped)
                            )
                            .trim_end()
                            .to_owned()
                        }));
                        queue.extend(follow_up);
                    }
                }
                SheetEffect::FocusEditor => open_sheet_editor(),
                SheetEffect::FocusGrid => focus_sheet_grid(),
                SheetEffect::ShowDraft => show_sheet_draft(true),
                SheetEffect::Save(format) => {
                    if engine_host.get_value().export(format).is_err() {
                        say(|s| &s.save_failed);
                    }
                }
                SheetEffect::ExportCsv(sheet) => {
                    if engine_host
                        .get_value()
                        .sheet_export_delimited(sheet, b',')
                        .is_err()
                    {
                        say(|s| &s.sheet_export_refused);
                    }
                }
                SheetEffect::FinishFirst => {
                    say(|s| &s.sheet_finish_first);
                    // Back to the open draft, which is kept as it is.
                    if sheet_formula.with_untracked(|f| f.inline_open) {
                        open_sheet_editor();
                    } else if let Some(bar) = input_by_id("sheetFormulaInput") {
                        let _ = bar.focus();
                    }
                }
                SheetEffect::Busy => say(|s| &s.sheet_busy),
                SheetEffect::PasteRefused => say(|s| &s.sheet_paste_refused),
                SheetEffect::TableRefused => say(|s| &s.sheet_table_refused),
                SheetEffect::TableLimit => say(|s| &s.sheet_table_limit),
                SheetEffect::Dropped(dropped) => {
                    // A save that was dropped has a notice of its own above the sheet.
                    if dropped.steps() > 0 {
                        announce_error(
                            strings.with_untracked(|s| {
                                sheet_dropped(s, locale.get_untracked(), dropped)
                            }),
                        );
                    }
                }
            }
        }
        if sync {
            sync_sheet_viewport();
        }
    });
    // A question to the worker that is never answered must not stall the sheet. The
    // worker host restarts a worker that stops answering; if an answer is lost on the way
    // anyway, everything still open is asked again once nothing came back for a while.
    let sheet_answers = StoredValue::new(0u64);
    let watch_sheet = keep(move || {
        if !sheet_grid.with_untracked(JadawelGridState::is_asking) {
            return;
        }
        let seen = sheet_answers.get_value();
        set_timeout(
            move || {
                if sheet_answers.get_value() != seen
                    || !is_sheet_document.get_untracked()
                    || !sheet_grid.with_untracked(JadawelGridState::is_asking)
                {
                    return;
                }
                sheet_grid.update(JadawelGridState::forget_requests);
                sync_sheet_viewport();
                let elsewhere = focus_is_elsewhere();
                let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                    g.set_focus_elsewhere(elsewhere);
                    let mut out = g.repeat_requests();
                    out.extend(g.run(f, local_civil_date()));
                    out
                });
                run_sheet_effects(effects);
            },
            std::time::Duration::from_millis(SHEET_ANSWER_MS),
        );
    });
    // Every key, click and button that acts on the sheet goes through its queue, in the
    // order the user gave them. Returns whether the sheet used the input.
    let sheet_input = keep(move |input: SheetInput| -> bool {
        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
            g.input(f, input, local_civil_date())
        });
        let used = !effects.is_empty();
        run_sheet_effects(effects);
        watch_sheet();
        used
    });
    // The worker answered, or its edits moved on: run what can run now.
    let settle_sheet = keep(move || {
        if !is_sheet_document.get_untracked() {
            return;
        }
        sheet_answers.update_value(|n| *n = n.wrapping_add(1));
        let (pending, stalled) = engine_host.get_value().sheet_edit_state();
        let room = engine_host.get_value().sheet_edit_room();
        let elsewhere = focus_is_elsewhere();
        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
            let mut out = Vec::new();
            g.set_focus_elsewhere(elsewhere);
            g.set_edit_room(room);
            if g.set_edit_state(f, pending, stalled) {
                out.push(SheetEffect::Sync);
            }
            out.extend(g.repeat_requests());
            out.extend(g.run(f, local_civil_date()));
            out
        });
        run_sheet_effects(effects);
        // A save cannot wait for a worker that stopped, or for a choice the user may not
        // know about.
        let (held, stopped) = engine_view.with_untracked(|v| (v.drafts, v.status.is_terminal()));
        if (held || stopped) && sheet_grid.try_update(JadawelGridState::cancel_saves) == Some(true)
        {
            say(if held {
                |s| &s.scene_edits_held
            } else {
                |s| &s.save_failed
            });
        }
        watch_sheet();
    });
    // A key in the cell editor or the formula bar.
    let sheet_editor_key = move |ev: ev::KeyboardEvent| {
        let key = sheet_key(&ev);
        let caret = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
            .map_or((0, 0), |el| {
                (
                    el.selection_start().ok().flatten().unwrap_or(0),
                    el.selection_end().ok().flatten().unwrap_or(0),
                )
            });
        let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
            g.editor_key(f, &key, caret, local_civil_date())
        });
        if !effects.is_empty() {
            ev.prevent_default();
        }
        run_sheet_effects(effects);
    };
    // Pasted text goes into the draft as plain text, never as a formula of its own.
    let sheet_field_paste = move |ev: ev::ClipboardEvent| {
        let pasted = ev
            .clipboard_data()
            .and_then(|dt| dt.get_data("text/plain").ok())
            .unwrap_or_default();
        if pasted.is_empty() {
            return;
        }
        ev.prevent_default();
        let (sel_start, sel_end) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
            .map(|el| {
                (
                    el.selection_start().ok().flatten().map(|n| n as usize),
                    el.selection_end().ok().flatten().map(|n| n as usize),
                )
            })
            .unwrap_or((None, None));
        sheet_formula.update(|f| {
            let _ = f.apply_paste(&pasted, sel_start, sel_end);
        });
        show_sheet_draft(true);
    };
    let sheet_view_actions = SheetViewActions {
        clipboard,
        input: StoredValue::new_local(Box::new(sheet_input)),
        sync_viewport: StoredValue::new_local(Box::new(sync_sheet_viewport)),
        settle: StoredValue::new_local(Box::new(settle_sheet)),
        run_effects: StoredValue::new_local(Box::new(run_sheet_effects)),
        show_draft: StoredValue::new_local(Box::new(show_sheet_draft)),
        editor_key: StoredValue::new_local(Box::new(sheet_editor_key)),
        field_paste: StoredValue::new_local(Box::new(sheet_field_paste)),
    };
    engine_host
        .get_value()
        .set_sheet_listener(move |event| match event {
            SheetHostEvent::Workbook(summary) => {
                worker_content_changed(summary.dirty);
                let loc = locale.get_untracked();
                let recalc_msg = announce_recalc_status(loc, summary.recalc);
                sheet_grid.update(|g| g.on_summary(summary));
                sheet_live.set(recalc_msg);
                sync_sheet_viewport();
                settle_sheet();
            }
            SheetHostEvent::Grid(patch) => {
                let loc = locale.get_untracked();
                let active_raw = patch.active_raw.clone();
                let reason = patch.active_stale.as_ref().map_or_else(String::new, |why| {
                    sheet_grid.with_untracked(|g| {
                        let sheets = g.summary.as_ref().map_or(&[][..], |s| s.sheets.as_slice());
                        stale_reason_text(loc, why, patch.sheet, sheets)
                    })
                });
                let announcement = announce_active_cell(
                    loc,
                    patch.active_row_index,
                    patch.active_col_index,
                    &patch.active_display,
                    patch.active_state,
                    &reason,
                );
                let addr = a1_address(patch.active_row_index, patch.active_col_index);
                let again = sheet_grid
                    .try_update(JadawelGridState::view_answered)
                    .unwrap_or(false);
                let accepted = sheet_grid
                    .try_update(|g| g.on_patch(patch))
                    .unwrap_or(false);
                if accepted {
                    sheet_grid.with_untracked(|g| {
                        sheet_formula.update(|f| g.show_contents(f, &active_raw));
                    });
                    if !is_element_focused("sheetNameBox") {
                        sheet_name_input.set(addr);
                    }
                    sheet_live.set(announcement);
                }
                if again {
                    sync_sheet_viewport();
                }
                settle_sheet();
            }
            SheetHostEvent::Hit { id, hit } => {
                let cell = hit
                    .filter(|hit| hit.hit.is_some())
                    .map(|hit| (hit.row_index, hit.col_index));
                sheet_grid.update(|g| g.on_click_answer(id, cell));
                settle_sheet();
            }
            SheetHostEvent::Clipboard(id, text) => clipboard.answer(id, text),
            SheetHostEvent::Cell(detail) => {
                sheet_grid.with_untracked(|g| {
                    if g.active_cell() == detail.at {
                        sheet_formula.update(|f| g.show_contents(f, &detail.raw));
                    }
                });
            }
            SheetHostEvent::Edge(edge) => {
                let moved = sheet_grid.try_update(|g| g.on_edge(&edge)).unwrap_or(false);
                if moved {
                    sync_sheet_viewport();
                }
                settle_sheet();
            }
            SheetHostEvent::NavFailed {
                jump,
                nav_epoch,
                nav_seq,
            } => {
                let again = !jump
                    && sheet_grid
                        .try_update(JadawelGridState::view_answered)
                        .unwrap_or(false);
                sheet_grid.update(|g| {
                    g.on_nav_failed(jump, nav_epoch, nav_seq);
                });
                if again {
                    sync_sheet_viewport();
                }
                settle_sheet();
            }
            SheetHostEvent::EditRejected(code) => {
                let refused = engine_host.get_value().take_refused_sheet_edits();
                let reason =
                    strings.with_untracked(|s| sheet_edit_refusal(s, code, refused.first()));
                let dropped = sheet_grid
                    .try_update(|g| g.on_refused(refused))
                    .unwrap_or_default();
                announce_error(strings.with_untracked(|s| {
                    format!(
                        "{} {}",
                        reason,
                        sheet_dropped(s, locale.get_untracked(), dropped)
                    )
                    .trim_end()
                    .to_owned()
                }));
                settle_sheet();
            }
            SheetHostEvent::Exported { format, bytes } => {
                let base_name = supervisor
                    .read_value()
                    .active_source()
                    .map(suggested_name)
                    .unwrap_or_else(|| format!("maktab-copy.{}", format.extension()));
                let stem = if format == LocalFormat::Xlsx
                    && base_name.to_ascii_lowercase().ends_with(".ods")
                {
                    &base_name[..base_name.len() - 4]
                } else {
                    &base_name
                };
                let name = crate::files::sanitize_download_name(stem, format);
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    sheet_grid.update(|g| g.on_saved(format));
                    say_offered();
                } else {
                    say(|s| &s.save_failed);
                }
            }
            SheetHostEvent::ExportFailed(code) => {
                announce_error(strings.with_untracked(|s| sheet_save_refusal(s, code)));
            }
            SheetHostEvent::Conflict => {
                clipboard.reset();
                sheet_grid.update(|g| g.recovery_conflict = true);
                say(|s| &s.sheet_conflict_banner);
            }
            SheetHostEvent::WorkerRestarted => {
                clipboard.reset();
                // An open draft stays open: it was never sent, so nothing is replayed.
                sheet_grid.update(JadawelGridState::on_worker_restarted);
            }
            SheetHostEvent::CanvasResized {
                width_px,
                height_px,
            } => {
                let changed = sheet_grid
                    .try_update(|g| g.set_viewport_size(width_px, height_px))
                    .unwrap_or(false);
                if changed {
                    sync_sheet_viewport();
                }
            }
        });
    // As sharp as the screen shows it, on the page or in front of the audience.
    let slide_edge = move || {
        let (presenting, size) =
            shara2e7_state.with_untracked(|d| (d.presenter.is_presenting(), slide_size(d)));
        audience_popup.with_value(|popup| shown_long_edge(presenting, size, popup.as_ref()))
    };
    let fit_slide = StoredValue::new_local(Box::new(move || {
        if let Some(edge) = slide_edge() {
            engine_host.get_value().slide_long_edge(edge);
        }
    }) as Box<dyn Fn()>);
    // Called from many places. Boxed, its code is there once.
    let presenter_sync = StoredValue::new_local(Box::new(move || {
        let (active, p_cur, p_next, blank_mode, at_end, presenting, loaded_detail) = shara2e7_state
            .with_untracked(|d| {
                (
                    d.active_slide,
                    d.presenter.current_slide_id(),
                    d.presenter.next_slide_id(),
                    d.presenter.blank_mode(),
                    d.presenter.is_at_end_card(),
                    d.presenter.is_presenting(),
                    d.active_detail.as_ref().map(|det| det.id),
                )
            });
        let blanked = blank_mode != BlankMode::None || at_end;
        let host = engine_host.get_value();
        host.set_presenter_slides(active, p_cur, p_next, blanked);
        let detail_target = if presenting { p_cur } else { active };
        if let Some(sid) = detail_target {
            if loaded_detail != Some(sid) {
                host.scene_slide_detail(sid);
            }
        }
        if presenting {
            if blank_mode == BlankMode::White {
                host.send_audience_event(AudienceEvent::White);
            } else if blanked {
                host.send_audience_event(AudienceEvent::Blank);
            } else if let Some(cur) = p_cur {
                host.scene_render_slide(cur, slide_edge().unwrap_or(1280), false);
            }
            if let Some(next) = p_next {
                host.scene_render_slide(next, 320, true);
            }
        } else if let Some(sid) = active {
            host.scene_render_slide(sid, slide_edge().unwrap_or(960), false);
        }
    }) as Box<dyn Fn()>);
    let sync_presenter_host_slides = move || presenter_sync.with_value(|sync| sync());
    let close_audience_popup = keep(move || {
        engine_host.get_value().detach_audience_port();
        audience_handshake.set_value(None);
        if let Some(popup) = audience_popup.write_value().take() {
            let _ = popup.close();
        }
    });
    let enter_inline_fallback_view = keep(move |reason: SceneFallbackReason| {
        close_audience_popup();
        shara2e7_state.update(|d| {
            d.presenter.enter_inline_fallback(reason, now_ms());
        });
        sync_presenter_host_slides();
        request_animation_frame(move || {
            if let Some(el) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("inlineAudienceView"))
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = el.focus();
            }
        });
    });
    let initiate_audience_handshake = move |popup: web_sys::Window, origin: String| -> bool {
        let Some(nonce) = random_nonce_16() else {
            // P3: Fail closed when Web Crypto CSPRNG is unavailable; never fall back to a clock nonce.
            let _ = popup.close();
            audience_handshake.set_value(None);
            audience_popup.set_value(None);
            return false;
        };
        let hs = AudienceHandshake::new(origin.clone(), nonce);
        let nonce_hex = hs.nonce_hex().to_owned();
        audience_handshake.set_value(Some(hs));
        audience_popup.set_value(Some(popup.clone()));
        post_audience_init(&popup, &origin, &nonce_hex);
        for delay_ms in [100u64, 300, 700, 1400] {
            let popup_c = popup.clone();
            let origin_c = origin.clone();
            let nonce_c = nonce_hex.clone();
            set_timeout(
                move || {
                    let still_same_pending = audience_handshake.with_value(|slot| {
                        slot.as_ref()
                            .is_some_and(|h| !h.is_consumed() && h.nonce_hex() == nonce_c)
                    });
                    if !still_same_pending || popup_c.closed().unwrap_or(true) {
                        return;
                    }
                    post_audience_init(&popup_c, &origin_c, &nonce_c);
                },
                Duration::from_millis(delay_ms),
            );
        }
        true
    };
    let end_presentation = keep(move || {
        let ev = shara2e7_state
            .try_update(|d| d.presenter.end(now_ms()))
            .unwrap_or(AudienceEvent::End);
        engine_host.get_value().send_audience_event(ev);
        close_audience_popup();
        sync_presenter_host_slides();
        // Return focus to the initiating Present control after exiting presentation.
        request_animation_frame(move || {
            if let Some(btn) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("shara2e7PresentBtn"))
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = btn.focus();
            }
        });
    });
    let handle_presenter_action =
        StoredValue::new_local(Box::new(move |action: PresentKeyAction| {
            let host = engine_host.get_value();
            match action {
                // One more Next on the end card leaves the show.
                PresentKeyAction::Next
                    if shara2e7_state.with_untracked(|d| d.presenter.next_ends_show()) =>
                {
                    end_presentation();
                }
                PresentKeyAction::Next => {
                    let next = shara2e7_state
                        .try_update(|d| d.presenter.next_slide())
                        .flatten();
                    if next.is_none() {
                        host.send_audience_event(AudienceEvent::Blank);
                    }
                    sync_presenter_host_slides();
                }
                PresentKeyAction::Prev => {
                    let _ = shara2e7_state.try_update(|d| d.presenter.prev_slide());
                    sync_presenter_host_slides();
                }
                PresentKeyAction::First => {
                    let _ = shara2e7_state.try_update(|d| d.presenter.first_slide());
                    sync_presenter_host_slides();
                }
                PresentKeyAction::Last => {
                    let _ = shara2e7_state.try_update(|d| d.presenter.last_slide());
                    sync_presenter_host_slides();
                }
                PresentKeyAction::Jump(slide_number) => {
                    let _ = shara2e7_state
                        .try_update(|d| d.presenter.jump_to_slide_number(slide_number));
                    sync_presenter_host_slides();
                }
                PresentKeyAction::TogglePause => {
                    shara2e7_state.update(|d| d.presenter.toggle_pause(now_ms()));
                    present_elapsed_ms
                        .set(shara2e7_state.with_untracked(|d| d.presenter.elapsed_ms(now_ms())));
                }
                PresentKeyAction::ToggleBlank => {
                    let blank_mode = shara2e7_state
                        .try_update(|d| {
                            let _ = d.presenter.toggle_blank();
                            d.presenter.blank_mode()
                        })
                        .unwrap_or(BlankMode::None);
                    if blank_mode == BlankMode::Black {
                        host.send_audience_event(AudienceEvent::Blank);
                    }
                    sync_presenter_host_slides();
                }
                PresentKeyAction::ToggleWhite => {
                    let blank_mode = shara2e7_state
                        .try_update(|d| {
                            let _ = d.presenter.toggle_white();
                            d.presenter.blank_mode()
                        })
                        .unwrap_or(BlankMode::None);
                    if blank_mode == BlankMode::White {
                        host.send_audience_event(AudienceEvent::White);
                    }
                    sync_presenter_host_slides();
                }
                PresentKeyAction::End => end_presentation(),
            }
        }) as Box<dyn Fn(PresentKeyAction)>);
    // Verify same-origin audience handshake messages (initial open + popup reload reconnect)
    // and hand over a fresh MessageChannel port bound to the verified nonce.
    if let Some(win) = web_sys::window() {
        let expected_origin = win.location().origin().unwrap_or_default();
        let on_audience_msg = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            if expected_origin.is_empty() || ev.origin() != expected_origin {
                return;
            }
            let data = ev.data();
            let kind = Reflect::get(&data, &"type".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let popup_opt = audience_popup.get_value();
            let source_matches = match (&popup_opt, ev.source()) {
                (Some(popup), Some(src)) => {
                    Object::is(&JsValue::from(src), &JsValue::from(popup.clone()))
                }
                _ => false,
            };
            if !source_matches {
                return;
            }
            if kind == "maktab-audience-hello" {
                let presenting_popup = shara2e7_state.with_untracked(|d| {
                    d.presenter.is_presenting() && !d.presenter.is_inline_fallback()
                });
                if !presenting_popup {
                    return;
                }
                if let Some(popup) = popup_opt {
                    let pending_unconsumed = audience_handshake.with_value(|slot| {
                        slot.as_ref()
                            .filter(|h| !h.is_consumed())
                            .map(|h| h.nonce_hex().to_owned())
                    });
                    if let Some(nonce_hex) = pending_unconsumed {
                        post_audience_init(&popup, &expected_origin, &nonce_hex);
                    } else {
                        // P2.4: Reloaded audience popup — detach stale port and issue a fresh nonce.
                        engine_host.get_value().detach_audience_port();
                        let _ = initiate_audience_handshake(popup, expected_origin.clone());
                    }
                }
                return;
            }
            if kind != "maktab-audience-ready" {
                return;
            }
            let nonce = Reflect::get(&data, &"nonce".into())
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            let ok = audience_handshake
                .try_update_value(|slot| {
                    slot.as_mut()
                        .is_some_and(|hs| hs.verify(&ev.origin(), source_matches, &nonce).is_ok())
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            if let (Some(popup), Ok(channel)) = (popup_opt, MessageChannel::new()) {
                let port1 = channel.port1();
                let port2 = channel.port2();
                let msg = Object::new();
                let _ = Reflect::set(&msg, &"type".into(), &"maktab-audience-port".into());
                // P3: Bind the transferred port strictly to the verified handshake nonce.
                let _ = Reflect::set(&msg, &"nonce".into(), &nonce.into());
                let transfer = Array::new();
                transfer.push(&port2);
                if popup
                    .post_message_with_transfer(&msg, &expected_origin, &transfer)
                    .is_ok()
                {
                    engine_host.get_value().attach_audience_port(port1);
                    // A show that was starting goes live now. A reloaded window joins the
                    // show as it is: paused, blanked or waiting for Resume.
                    shara2e7_state.update(|d| d.presenter.audience_connected(now_ms()));
                    sync_presenter_host_slides();
                } else {
                    port1.close();
                    port2.close();
                }
            }
        });
        let _ = win
            .add_event_listener_with_callback("message", on_audience_msg.as_ref().unchecked_ref());
        on_audience_msg.forget();

        // The share panel is a module of its own that is only loaded when somebody opens it.
        // It asks here for what is open, with every edit up to now. Nothing is sent from here.
        let open_copy = Closure::<dyn FnMut() -> JsValue>::new(move || {
            engine_host
                .get_value()
                .recovery_copy()
                .map_or(JsValue::NULL, |copy| {
                    Uint8Array::from(copy.as_slice()).into()
                })
        });
        let _ = Reflect::set(&win, &"maktabLocalCopy".into(), open_copy.as_ref());
        open_copy.forget();

        // P2.2: Document-level PowerPoint keyboard & clicker handler active throughout presentation.
        if let Some(doc) = win.document() {
            let on_present_key =
                Closure::<dyn FnMut(KeyboardEvent)>::new(move |ev: KeyboardEvent| {
                    if !shara2e7_state.with_untracked(|d| d.presenter.is_presenting()) {
                        return;
                    }
                    if ev.ctrl_key() || ev.meta_key() || ev.alt_key() || is_text_entry_target(&ev) {
                        return;
                    }
                    let action = shara2e7_state
                        .try_update(|d| {
                            let keys = &mut d.presenter.key_decoder;
                            if keys.leaves_to_button(&ev.key()) && is_pressable_target(&ev) {
                                return None;
                            }
                            keys.on_key(&ev.key(), ev.is_composing())
                        })
                        .flatten();
                    if let Some(act) = action {
                        ev.prevent_default();
                        handle_presenter_action.with_value(|f| f(act));
                    }
                });
            let _ = doc.add_event_listener_with_callback(
                "keydown",
                on_present_key.as_ref().unchecked_ref(),
            );
            on_present_key.forget();
        }
    }
    // Every slide or diagram edit goes through here. The editor shows it at once and
    // counts it, so a second drag made before the first is confirmed builds on it.
    // This and the next ones are called from many places. Boxed, their code is there once.
    let scene_op_sender = StoredValue::new_local(Box::new(move |op: SceneOp| -> SceneSent {
        engine_host.get_value().scene_edit(op.clone())?;
        if is_rosoom_document.get_untracked() {
            rosoom_state.update(|st| st.sent(op));
        } else if is_shara2e7_document.get_untracked() {
            shara2e7_state.update(|st| st.sent(op));
        }
        Ok(())
    }) as Box<dyn Fn(SceneOp) -> SceneSent>);
    let send_scene_op = move |op: SceneOp| scene_op_sender.with_value(|send| send(op));
    // Say why typed text or a save has to wait: edits that a fault held back, or not.
    let announce_save_failed = keep(move || {
        say(if engine_view.with_untracked(|view| view.drafts) {
            |s| &s.scene_edits_held
        } else {
            |s| &s.save_failed
        });
    });
    // An edit that cannot be sent is not made. What was dragged is back at its place, so the
    // user is told why.
    let edit_scene = StoredValue::new_local(Box::new(move |op: SceneOp| {
        if send_scene_op(op).is_err() {
            say(if engine_view.with_untracked(|view| view.drafts) {
                |s| &s.scene_edits_held
            } else {
                |s| &s.scene_not_done
            });
        }
    }) as Box<dyn Fn(SceneOp)>);
    // Text being typed goes into the document: while it is typed, and before anything
    // else happens to the document. False means it could not be sent: it is then kept
    // where it is typed.
    let scene_text_saver = StoredValue::new_local(Box::new(move || {
        let too_long = if is_rosoom_document.get_untracked() {
            rosoom_state.try_update(RosoomEditorState::hold_long_text)
        } else if is_shara2e7_document.get_untracked() {
            shara2e7_state.try_update(Shara2e7EditorState::hold_long_text)
        } else {
            None
        };
        if too_long == Some(true) {
            say(|s| &s.scene_text_too_long);
            return false;
        }
        if rosoom_state.with_untracked(RosoomEditorState::has_rejected_text)
            || shara2e7_state.with_untracked(Shara2e7EditorState::has_rejected_text)
        {
            say(|s| &s.scene_text_refused);
            return false;
        }
        let edits = if is_rosoom_document.get_untracked() {
            rosoom_state.try_update(RosoomEditorState::take_text_edits)
        } else if is_shara2e7_document.get_untracked() {
            shara2e7_state.try_update(Shara2e7EditorState::take_text_edits)
        } else {
            None
        };
        for op in edits.unwrap_or_default() {
            if let Err(code) = send_scene_op(op) {
                rosoom_state.update(RosoomEditorState::text_edits_refused);
                shara2e7_state.update(Shara2e7EditorState::text_edits_refused);
                if code == WebErrorCode::Limit {
                    say(|s| &s.scene_text_too_long);
                } else {
                    announce_save_failed();
                }
                return false;
            }
        }
        true
    }) as Box<dyn Fn() -> bool>);
    let save_scene_text = move || scene_text_saver.with_value(|save| save());
    // `now`: the user leaves the text. Else what was typed waits for the edit before it.
    let commit_scene_text = StoredValue::new_local(Box::new(move |now: bool| {
        let due = now
            || if is_rosoom_document.get_untracked() {
                rosoom_state.with_untracked(RosoomEditorState::text_is_due)
            } else {
                shara2e7_state.with_untracked(Shara2e7EditorState::text_is_due)
            };
        if due {
            save_scene_text();
        }
    }) as Box<dyn Fn(bool)>);
    let send_typed = move |now: bool| commit_scene_text.with_value(|send| send(now));
    // A text the document refused after it was left: back to it, with what was typed, as
    // soon as the caret is in no other text.
    Effect::new(move |_| {
        let diagram = rosoom_state.with(RosoomEditorState::can_bring_back);
        let deck = shara2e7_state.with(Shara2e7EditorState::can_bring_back);
        if diagram {
            rosoom_state.update(|st| {
                st.bring_back();
            });
        }
        if deck && shara2e7_state.try_update(Shara2e7EditorState::bring_back) == Some(true) {
            sync_presenter_host_slides();
        }
        if diagram || deck {
            send_typed(false);
        }
    });
    // The file being saved goes without the texts that cannot come back, as the user said.
    // They are given up once it is there.
    let leaves_texts_out = StoredValue::new(Vec::<LeftText>::new());
    // The texts that wait to be shown again, as they are named to the user.
    let waiting_texts = move || {
        let mut texts = rosoom_state.with_untracked(RosoomEditorState::waiting_texts);
        texts.extend(shara2e7_state.with_untracked(Shara2e7EditorState::waiting_texts));
        texts
    };
    // The names of `texts`, then what is to be said about them.
    let about_texts = move |texts: &[WaitingText], picks: &[Pick]| {
        let mut said = String::new();
        for text in texts {
            if !said.is_empty() {
                said.push_str(" · ");
            }
            if !text.name.is_empty() {
                // Kept apart, so that a name in the other script does not turn the line.
                said.push_str(&format!("“\u{2068}{}\u{2069}”", text.name));
            }
            if let Some(slide) = text.slide {
                let number = text_now(strings, |s| &s.scene_slide_number);
                said.push_str(&format!(" ({})", number.replace("{n}", &slide.to_string())));
            }
        }
        if !said.is_empty() {
            said.push(':');
        }
        for pick in picks {
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(&text_now(strings, *pick));
        }
        said
    };
    let hands_are_free = move || {
        rosoom_state.with_untracked(RosoomEditorState::hands_are_free)
            && shara2e7_state.with_untracked(Shara2e7EditorState::hands_are_free)
    };
    // What to say about the texts that wait while the user types in another one.
    let about_waiting = move |mut texts: Vec<WaitingText>| {
        let free = hands_are_free();
        texts.retain(|text| !text.stuck);
        let (refused, others): (Vec<_>, Vec<_>) = texts.into_iter().partition(|text| text.refused);
        let waits: Pick = |s| &s.scene_text_waits;
        if refused.is_empty() {
            about_texts(&others, &[waits])
        } else if free {
            about_texts(&refused, &[|s| &s.scene_text_refused])
        } else {
            about_texts(&refused, &[|s| &s.scene_text_refused, waits])
        }
    };
    engine_host
        .get_value()
        .set_scene_listener(move |event: SceneHostEvent| match event {
            SceneHostEvent::Diagram(summary) => {
                rosoom_state.update(|st| st.on_summary(summary));
                send_typed(false);
            }
            SceneHostEvent::Line { rev, view, is_last } => {
                rosoom_state.update(|st| st.on_line(rev, view, is_last));
            }
            SceneHostEvent::Deck(summary) => {
                shara2e7_state.update(|st| st.on_summary(summary));
                let detail_target = shara2e7_state.with_untracked(|d| {
                    if d.presenter.is_presenting() {
                        d.presenter.current_slide_id().or(d.active_slide)
                    } else {
                        d.active_slide
                    }
                });
                let host = engine_host.get_value();
                if let Some(sid) = detail_target {
                    host.scene_slide_detail(sid);
                }
                sync_presenter_host_slides();
                send_typed(false);
            }
            SceneHostEvent::TextStyle(style) => {
                let set = |draft: &mut TextDraft, is_last| match style {
                    Some(style) => draft.is_drawn(style, is_last),
                    None => draft.close(),
                };
                if is_rosoom_document.get_untracked() {
                    rosoom_state.update(|st| {
                        let is_last = st.sent_edits().only_type();
                        set(&mut st.label, is_last);
                    });
                } else {
                    shara2e7_state.update(|st| {
                        let is_last = st.sent_edits().is_empty();
                        set(&mut st.shape_text, is_last);
                    });
                }
            }
            SceneHostEvent::SlideDetail { rev, detail } => {
                shara2e7_state.update(|st| st.on_slide_detail(detail, rev));
                send_typed(false);
            }
            SceneHostEvent::SlideDetailFailed { slide, code } => {
                let read_only = shara2e7_state
                    .try_update(|st| st.on_slide_detail_failed(slide, code))
                    .unwrap_or(false);
                let mut texts = waiting_texts();
                texts.retain(|text| text.stuck);
                let mut why = String::new();
                if read_only {
                    why = text_now(strings, |s| &s.shara2e7_slide_too_large);
                }
                if !texts.is_empty() {
                    if read_only {
                        why.push(' ');
                    }
                    why.push_str(&about_texts(&texts, &[|s| &s.scene_text_stuck]));
                }
                if !why.is_empty() {
                    announce_error(why);
                }
            }
            SceneHostEvent::InspectFailed(code) => {
                // The document stays on screen. The editor says why it is read-only.
                if is_rosoom_document.get_untracked() {
                    rosoom_state.update(|st| st.on_inspect_failed(code));
                } else {
                    shara2e7_state.update(|st| st.on_inspect_failed(code));
                }
            }
            SceneHostEvent::Hit(target) => {
                // Text typed for the node being left is saved first, as on a click.
                let same = rosoom_state.with_untracked(|st| st.selected == target);
                if same || save_scene_text() {
                    rosoom_state.update(|st| st.select(target));
                }
            }
            // Another slide is on the page now: a text left on the old one goes with it.
            SceneHostEvent::SlideFrame {
                slide,
                thumbnail: false,
                ..
            } => drop_left_text(&format!(":not([data-text^=\"{slide}.\"])")),
            SceneHostEvent::SlideFrame { .. } => {}
            SceneHostEvent::SlideRoom => fit_slide.with_value(|fit| fit()),
            SceneHostEvent::TextDrawn => text_is_drawn(),
            // What hides the old text would stay for good.
            SceneHostEvent::TextNotDrawn => drop_left_text(".covers"),
            SceneHostEvent::FontReady => {
                // The field is measured again with its own font.
                rosoom_state.update(|_| {});
                shara2e7_state.update(|_| {});
            }
            SceneHostEvent::AudienceNav(intent) => {
                if shara2e7_state.with_untracked(|d| d.presenter.is_presenting()) {
                    handle_presenter_action
                        .with_value(|f| f(PresentKeyAction::from_nav_intent(intent)));
                }
            }
            SceneHostEvent::EditUnchanged { rev } => {
                rosoom_state.update(|st| st.edit_unchanged(rev));
                send_typed(false);
            }
            SceneHostEvent::EditRejected(code) => {
                let ops = engine_host.get_value().take_refused_scene_edits();
                let typed = matches!(ops.first(), Some(SceneOp::Type(_)));
                let behind = count_other_edits(ops.get(1..).unwrap_or_default());
                let again = if is_rosoom_document.get_untracked() {
                    rosoom_state.try_update(|st| st.edits_refused(ops, code))
                } else {
                    shara2e7_state.try_update(|st| st.edits_refused(ops, code))
                };
                let again = again.unwrap_or_default();
                let mut others_lost = count_other_edits(&again) < behind;
                // What has nothing to do with the refused edit goes on.
                for op in again {
                    if send_scene_op(op).is_err() {
                        rosoom_state.update(RosoomEditorState::refused);
                        shara2e7_state.update(Shara2e7EditorState::refused);
                        others_lost = behind > 0;
                        break;
                    }
                }
                send_typed(false);
                let here = rosoom_state.with_untracked(RosoomEditorState::has_rejected_text)
                    || shara2e7_state.with_untracked(Shara2e7EditorState::has_rejected_text);
                // One that was only dropped with the refused edit, and can come back now, is
                // sent again without a word.
                let free = hands_are_free();
                let mut waiting = waiting_texts();
                waiting.retain(|text| !text.stuck && (text.refused || !free));
                let mut why = String::new();
                if here {
                    why = text_now(strings, |s| &s.scene_text_refused);
                } else if !waiting.is_empty() {
                    // It is not the text the user is in: say which one.
                    why = about_waiting(waiting);
                } else if !typed || code == WebErrorCode::Conflict {
                    why = text_now(strings, |s| &s.save_failed);
                }
                if others_lost {
                    if !why.is_empty() {
                        why.push(' ');
                    }
                    why.push_str(&text_now(strings, |s| &s.scene_later_edits_lost));
                }
                if !why.is_empty() {
                    announce_error(why);
                }
            }
            SceneHostEvent::Losses { format, losses } => {
                // Empty when there is nothing to ask. No edit is on its way now, so the file
                // is written as it was when this was answered.
                if !losses.is_empty() {
                    let ask = text_now(strings, |s| &s.shara2e7_save_loses);
                    let ask = ask.replace("{list}", &losses);
                    if !agreed(&ask) {
                        leaves_texts_out.set_value(Vec::new());
                        engine_host.get_value().decline_save();
                        return;
                    }
                }
                if engine_host.get_value().export_when_idle(format).is_err() {
                    leaves_texts_out.set_value(Vec::new());
                    announce_save_failed();
                }
            }
            SceneHostEvent::Exported { format, bytes } => {
                let raw_name = supervisor
                    .read_value()
                    .active_source()
                    .map(|s| s.display_name.clone())
                    .unwrap_or_else(|| "maktab-copy".to_owned());
                let name = sanitize_download_name(&raw_name, format);
                let left_out = leaves_texts_out.get_value();
                leaves_texts_out.set_value(Vec::new());
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    if !left_out.is_empty() {
                        shara2e7_state.update(|st| st.drop_stuck_texts(&left_out));
                    }
                    // Saved in its own format: nothing is lost by closing it now.
                    if matches!(
                        format,
                        LocalFormat::Drawio
                            | LocalFormat::MaktabDiagram
                            | LocalFormat::Vsdx
                            | LocalFormat::Odg
                            | LocalFormat::Fodg
                    ) && is_rosoom_document.get_untracked()
                    {
                        rosoom_state.update(|st| {
                            st.saved_rev = st.summary.as_ref().map_or(0, |s| s.rev);
                        });
                    } else if matches!(format, LocalFormat::Pptx | LocalFormat::Odp)
                        && is_shara2e7_document.get_untracked()
                    {
                        shara2e7_state.update(|st| {
                            st.saved_rev = st.summary.as_ref().map_or(0, |s| s.rev);
                        });
                    }
                    let mut failed = failed_before.get_value();
                    failed.retain(|lost| *lost != format);
                    if failed.is_empty() {
                        say_offered();
                    } else {
                        let files: Vec<_> = failed
                            .iter()
                            .map(|format| format!("\u{2068}.{}\u{2069}", format.extension()))
                            .collect();
                        let why = text_now(strings, |s| &s.save_other_failed);
                        announce_error(why.replace("{files}", &files.join(" · ")));
                    }
                } else {
                    say(|s| &s.save_failed);
                }
                if !engine_host.get_value().is_saving() {
                    failed_before.set_value(Vec::new());
                }
            }
            SceneHostEvent::ExportFailed(_) => {
                leaves_texts_out.set_value(Vec::new());
                announce_save_failed();
                let host = engine_host.get_value();
                let failed = host.take_failed_saves();
                if host.is_saving() {
                    failed_before.update_value(|before| before.extend(failed));
                } else {
                    failed_before.set_value(Vec::new());
                }
            }
            SceneHostEvent::WorkerRestarted { held } => {
                rosoom_state.update(|st| st.on_worker_restarted(held));
                let mut blanked = false;
                shara2e7_state.update(|st| {
                    blanked = st.on_worker_restarted(now_ms(), held);
                });
                if held {
                    say(|s| &s.scene_edits_held);
                }
                if blanked {
                    engine_host
                        .get_value()
                        .send_audience_event(AudienceEvent::Blank);
                    present_elapsed_ms
                        .set(shara2e7_state.with_untracked(|d| d.presenter.elapsed_ms(now_ms())));
                }
            }
        });
    // A text that came back selected its item by itself, and one the document refused stays
    // as it is until the user goes into it. Keys and tools leave both alone, and say why.
    let selection_waits = StoredValue::new_local(Box::new(move || {
        let (rejected, moved) = if is_rosoom_document.get_untracked() {
            rosoom_state.with_untracked(|st| (st.has_rejected_text(), st.came_back()))
        } else if is_shara2e7_document.get_untracked() {
            shara2e7_state.with_untracked(|d| {
                let shown = !d.presenter.is_presenting();
                (shown && d.shape_text.is_rejected(), shown && d.came_back())
            })
        } else {
            (false, false)
        };
        if rejected {
            // Nothing is sent: it says what is wrong with the text.
            return !save_scene_text();
        }
        if moved {
            say(|s| &s.scene_text_came_back);
        }
        moved
    }) as Box<dyn Fn() -> bool>);
    let apply_scene_op = StoredValue::new_local(Box::new(move |op: SceneOp| {
        // The last thing to undo is a text the document does not have.
        if matches!(op, SceneOp::Undo)
            && (rosoom_state.try_update(RosoomEditorState::take_back_text) == Some(true)
                || shara2e7_state.try_update(Shara2e7EditorState::take_back_text) == Some(true))
        {
            return send_typed(false);
        }
        if acts_on_selected(&op) && selection_waits.with_value(|waits| waits()) {
            return;
        }
        if save_scene_text() {
            edit_scene.with_value(|edit| edit(op));
        }
    }) as Box<dyn Fn(SceneOp)>);
    let export_scene = StoredValue::new_local(Box::new(move |format: LocalFormat| {
        if !save_scene_text() {
            return;
        }
        let waiting = waiting_texts();
        if waiting.iter().any(|text| !text.stuck) {
            // The file would be without a text the user has typed.
            return announce_error(about_waiting(waiting));
        }
        if !waiting.is_empty() {
            // These cannot come back. Without a question, nothing could be saved any more.
            let ask = about_texts(
                &waiting,
                &[|s| &s.scene_text_stuck, |s| &s.scene_text_drop_ask],
            );
            if !agreed(&ask) {
                return;
            }
        }
        leaves_texts_out.set_value(shara2e7_state.with_untracked(Shara2e7EditorState::stuck_texts));
        let host = engine_host.get_value();
        // A picture of a diagram is not the file that is edited on.
        let keeps_diagram = is_rosoom_document.get_untracked()
            && matches!(
                format,
                LocalFormat::Drawio
                    | LocalFormat::MaktabDiagram
                    | LocalFormat::Vsdx
                    | LocalFormat::Odg
                    | LocalFormat::Fodg
            );
        let sent = if is_shara2e7_document.get_untracked() || keeps_diagram {
            // What the file would lose is said before it is written.
            host.losses_when_idle(format, locale.get_untracked() == Locale::Ar)
        } else {
            host.export_when_idle(format)
        };
        if sent.is_err() {
            leaves_texts_out.set_value(Vec::new());
            announce_save_failed();
        }
    }) as Box<dyn Fn(LocalFormat)>);
    let select_scene_target = StoredValue::new_local(Box::new(move |target: Option<SceneTarget>| {
        if save_scene_text() {
            rosoom_state.update(|st| st.select(target));
        }
    }) as Box<dyn Fn(Option<SceneTarget>)>);
    let toggle_scene_target = StoredValue::new_local(Box::new(move |target: SceneTarget| {
        if save_scene_text() {
            rosoom_state.update(|st| st.toggle(target));
        }
    }) as Box<dyn Fn(SceneTarget)>);
    let select_diagram_page = StoredValue::new_local(Box::new(move |page: u32| -> bool {
        let saved = save_scene_text();
        rosoom_state
            .try_update(|st| st.show_page_if_saved(page, saved))
            .unwrap_or(false)
    }) as Box<dyn Fn(u32) -> bool>);
    let select_slide_shape = StoredValue::new_local(Box::new(move |shape: u64| {
        if save_scene_text() {
            shara2e7_state.update(|st| st.select_shape(Some(shape)));
        }
    }) as Box<dyn Fn(u64)>);
    let select_shara2e7_slide = StoredValue::new_local(Box::new(move |slide_id: u64| {
        if !save_scene_text() {
            return;
        }
        let changed = shara2e7_state
            .try_update(|d| d.select_slide(slide_id))
            .unwrap_or(false);
        if changed {
            sync_presenter_host_slides();
        }
    }) as Box<dyn Fn(u64)>);
    let scene_surface = SceneSurface {
        is_rosoom: is_rosoom_document,
        is_shara2e7: is_shara2e7_document,
        rosoom: rosoom_state,
        deck: shara2e7_state,
        commit: commit_scene_text,
        tapped: StoredValue::new(false),
        holds: StoredValue::new(None),
        from_list: StoredValue::new(false),
        fingers: StoredValue::new(Vec::new()),
        held: StoredValue::new(HeldKey::default()),
    };
    let edit_scene_text = StoredValue::new_local(Box::new(move || {
        scene_surface.edit_text(false);
    }) as Box<dyn Fn()>);
    // The engine draws the page without the text the caret is in, and with what is dragged
    // where it would be after letting go.
    Effect::new(move |_| {
        let mut trial = None;
        let mut line = None;
        let target = if is_rosoom_document.get() {
            line = rosoom_state.with(RosoomEditorState::line_ask);
            trial = rosoom_state.with(RosoomEditorState::trial);
            rosoom_state.with(|st| st.text_target().filter(|_| st.label.open))
        } else if is_shara2e7_document.get() {
            shara2e7_state.with(|d| d.text_target().filter(|_| d.shape_text.open))
        } else {
            None
        };
        let host = engine_host.get_value();
        host.scene_edit_text(target);
        host.scene_try(trial);
        host.scene_line(line);
    });
    let schedule_present_tick = move || {
        fn tick(
            shara2e7_state: RwSignal<Shara2e7EditorState>,
            present_elapsed_ms: RwSignal<u64>,
            audience_popup: StoredValue<Option<web_sys::Window>, LocalStorage>,
            audience_handshake: StoredValue<Option<AudienceHandshake>, LocalStorage>,
            engine_host: StoredValue<EngineHost, LocalStorage>,
            fit_slide: StoredValue<Box<dyn Fn()>, LocalStorage>,
        ) {
            let presenting = shara2e7_state.with_untracked(|d| d.presenter.is_presenting());
            if !presenting {
                return;
            }
            // P2.5: Detect closed audience popup and log `popup_closed` (never `worker_trap`).
            let popup_closed = audience_popup
                .get_value()
                .is_some_and(|w| w.closed().unwrap_or(false));
            if popup_closed {
                audience_popup.set_value(None);
                audience_handshake.set_value(None);
                engine_host.get_value().detach_audience_port();
                shara2e7_state.update(|d| d.presenter.on_popup_closed(now_ms()));
            }
            // The audience's window may be on another screen now, or fill it.
            fit_slide.with_value(|fit| fit());
            present_elapsed_ms
                .set(shara2e7_state.with_untracked(|d| d.presenter.elapsed_ms(now_ms())));
            set_timeout(
                move || {
                    tick(
                        shara2e7_state,
                        present_elapsed_ms,
                        audience_popup,
                        audience_handshake,
                        engine_host,
                        fit_slide,
                    )
                },
                Duration::from_millis(500),
            );
        }
        // Soon after the start: the console is laid out by then, and its size known.
        set_timeout(
            move || {
                tick(
                    shara2e7_state,
                    present_elapsed_ms,
                    audience_popup,
                    audience_handshake,
                    engine_host,
                    fit_slide,
                )
            },
            Duration::from_millis(50),
        );
    };
    let open_audience_popup = move || -> Option<(String, web_sys::Window)> {
        let win = web_sys::window()?;
        let origin = win.location().origin().ok()?;
        let popup = win
            .open_with_url_and_target_and_features(
                &format!("/{AUDIENCE_FRAGMENT}"),
                "maktab-audience",
                "popup,width=1024,height=640",
            )
            .ok()
            .flatten()?;
        Some((origin, popup))
    };
    let start_presentation = StoredValue::new_local(Box::new(move || {
        if !save_scene_text() {
            return;
        }
        shara2e7_state.update(|d| {
            d.shape_text.close();
            d.notes.close();
            d.in_notes = false;
        });
        let started = shara2e7_state
            .try_update(|d| {
                let sum = d.summary.clone()?;
                let active = d.active_slide;
                Some(d.presenter.start(&sum, active, now_ms()))
            })
            .flatten();
        match started {
            Some(Ok(_first_slide)) => {
                present_elapsed_ms.set(0);
                if let Some((origin, popup)) = open_audience_popup() {
                    if initiate_audience_handshake(popup, origin) {
                        // Stay in PresentState::Starting until verified handshake completes `mark_live`.
                        sync_presenter_host_slides();
                        request_animation_frame(move || {
                            if let Some(el) = web_sys::window()
                                .and_then(|w| w.document())
                                .and_then(|d| d.get_element_by_id("presenterConsole"))
                                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
                            {
                                let _ = el.focus();
                            }
                        });
                    } else {
                        enter_inline_fallback_view(SceneFallbackReason::PopupDenied);
                    }
                } else {
                    // Popup denied: switch to inline audience-only view with private DOM removed.
                    enter_inline_fallback_view(SceneFallbackReason::PopupDenied);
                }
                schedule_present_tick();
            }
            Some(Err(_)) => {
                say(|s| &s.present_empty_sequence);
            }
            None => {}
        }
    }) as Box<dyn Fn()>);
    let resume_presenter_recovery = StoredValue::new_local(Box::new(move || {
        let reason = shara2e7_state.with_untracked(|d| d.presenter.fallback_reason());
        if reason == SceneFallbackReason::PopupClosed {
            shara2e7_state.update(|d| d.presenter.resume_when_connected());
            if let Some((origin, popup)) = open_audience_popup() {
                if initiate_audience_handshake(popup, origin) {
                    sync_presenter_host_slides();
                    return;
                }
            }
            enter_inline_fallback_view(SceneFallbackReason::PopupDenied);
            return;
        }
        let resumed = shara2e7_state
            .try_update(|d| {
                let sum = d.summary.clone()?;
                Some(d.presenter.resume_after_recovery(&sum, now_ms()))
            })
            .flatten();
        if matches!(resumed, Some(Ok(_))) {
            sync_presenter_host_slides();
        }
    }) as Box<dyn Fn()>);
    // A browser gives full screen only to the window that was clicked. From the console
    // this brings the audience window forward, where its own button, F and double-click
    // ask for it. The inline view is in this window and asks here. A refusal changes
    // nothing about the show.
    let request_audience_fullscreen = StoredValue::new_local(Box::new(move || {
        if let Some(popup) = audience_popup
            .get_value()
            .filter(|w| !w.closed().unwrap_or(true))
        {
            let _ = popup.focus();
            return;
        }
        if let Some(view) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("inlineAudienceView"))
        {
            request_fullscreen(&view, move |granted| {
                if !granted {
                    say(|s| &s.present_fullscreen_refused);
                }
            });
        }
    }) as Box<dyn Fn()>);
    let apply_pdf_edit = move |edit: PdfEdit| {
        if pdf_edit_pending.get_untracked()
            || !pdf_viewer.with_untracked(WathaeqViewerState::can_organize)
        {
            return;
        }
        match engine_host.get_value().pdf_edit(edit) {
            Ok(()) => pdf_edit_pending.set(true),
            Err(WebErrorCode::Permission) => {
                say(|s| &s.pdf_save_refused);
            }
            Err(_) => {}
        }
    };
    let run_pdf_search = move |raw_query: String| {
        pdf_search.update(|s| s.query = raw_query);
        let query = pdf_search.with_untracked(WathaeqSearchState::build_query);
        match query {
            Some(q) => engine_host.get_value().pdf_search(q),
            None => pdf_search.update(|s| {
                s.results = Default::default();
                s.active_index = 0;
            }),
        }
    };
    // A deck or diagram edit, saved or typed, marks the file as changed: closing it or
    // opening another one then asks first.
    Effect::new(move |_| {
        let unsaved = (is_rosoom_document.get()
            && rosoom_state.with(RosoomEditorState::has_unsaved_work))
            || (is_shara2e7_document.get()
                && shara2e7_state.with(Shara2e7EditorState::has_unsaved_work));
        let mut sup = supervisor.write_value();
        sup.set_scene_unsaved(unsaved);
        set_is_dirty.set(sup.has_unsaved());
    });
    // An Undo that removes the item being typed in also removes the typed text: say so.
    Effect::new(move |_| {
        let diagram = rosoom_state.with(|st| st.text_discarded);
        let deck = shara2e7_state.with(|d| d.text_discarded);
        if diagram {
            rosoom_state.update(|st| st.text_discarded = false);
        }
        if deck {
            shara2e7_state.update(|d| d.text_discarded = false);
        }
        if diagram || deck {
            say(|s| &s.scene_text_discarded);
        }
    });
    let sync = keep(move || {
        let sup = supervisor.read_value();
        let st = sup.state();
        // The document of now goes away. Whatever save has not ended is lost with it.
        let session = sup.active_source().map(|_| st.session);
        let save_lost =
            engine_session.get_value().is_some() && engine_session.get_value() != session && {
                let queued = sheet_grid.try_update(JadawelGridState::cancel_saves);
                let waits = save_waits.get_untracked();
                save_waits.set(false);
                waits || queued == Some(true) || engine_host.get_value().is_saving()
            };
        set_locale.set(st.locale);
        set_phase.set(st.phase);
        set_route.set(st.route);
        set_is_dirty.set(sup.has_unsaved());
        saved_on_device.set(st.saved_on_device());
        set_filename.set(sup.active_source().map(|s| s.display_name.clone()));
        closing.set(sup.pending_close());
        if let Some(next) = sup.pending_replace() {
            next_name.set(next.display_name.clone());
        }
        set_has_dirty_prompt.set(sup.pending_close() || sup.pending_replace().is_some());
        editable.set(sup.editable());
        binary_draft.set(sup.active_source().is_some_and(|src| !src.can_export()));
        restart_failed.set(sup.restart_failed());
        let names = queue.with_value(|files| {
            files
                .iter()
                .map(|item| sanitize_display_filename(&item.file.name()))
                .collect::<Vec<_>>()
        });
        if queued.with_untracked(|old| *old != names) {
            queued.set(names);
        }
        if !is_composing.get_untracked() {
            let text = if sup.editable() || st.phase == Phase::Recovering {
                sup.textarea_value()
            } else {
                String::new()
            };
            if editor_text.with_untracked(|last| last.as_str() != text) {
                set_editor_text.set(text);
                text_rev.set_value(text_rev.get_value().wrapping_add(1));
            }
        }
        let announcement = sup.last_announcement();
        set_status_live.set(announcement.map(|a| a.message.clone()).unwrap_or_default());
        set_status_assertive
            .set(announcement.is_some_and(|a| a.politeness == LivePoliteness::Assertive));
        set_toast_message.set(announcement.map(|a| a.message.clone()));
        // Keep the engine worker on the active document. Text engines receive each
        // committed change as one edit, so an IME preedit never reaches the worker.
        match sup.active_source() {
            Some(source) => {
                let pdf_doc = source.engine == WebEngine::Wathaeq
                    && (!source.original_bytes.is_empty() || source.format == LocalFormat::Xfdf);
                if is_pdf_document.get_untracked() != pdf_doc {
                    is_pdf_document.set(pdf_doc);
                }
                let sheet_doc = source.engine == WebEngine::Jadawel
                    && (!source.original_bytes.is_empty()
                        || matches!(source.format, LocalFormat::Ods | LocalFormat::Tsv));
                if is_sheet_document.get_untracked() != sheet_doc {
                    is_sheet_document.set(sheet_doc);
                }
                let rosoom_doc = source.engine == WebEngine::Rosoom;
                if is_rosoom_document.get_untracked() != rosoom_doc {
                    is_rosoom_document.set(rosoom_doc);
                }
                let shara2e7_doc = source.engine == WebEngine::Shara2e7;
                if is_shara2e7_document.get_untracked() != shara2e7_doc {
                    is_shara2e7_document.set(shara2e7_doc);
                }
                let text = source.can_edit_text()
                    && CommandFamily::of_engine(source.engine) == CommandFamily::Text;
                if engine_session.get_value() != Some(st.session) {
                    engine_session.set_value(Some(st.session));
                    if let Some(panel) = document().get_element_by_id("enginePanel") {
                        let _ =
                            panel.set_attribute("data-local-session", &st.generation.to_string());
                    }
                    pdf_edit_pending.set(false);
                    pdf_viewer.update(WathaeqViewerState::reset);
                    pdf_search.update(WathaeqSearchState::clear);
                    pdf_semantics.update(PdfSemanticsStore::clear);
                    pdf_page_input.set(String::new());
                    pdf_page_live.set(String::new());
                    scrub_pdf_unlock_value();
                    clipboard.reset();
                    sheet_grid.update(JadawelGridState::reset);
                    sheet_formula.update(FormulaBarState::reset);
                    sheet_name_input.set(String::from("A1"));
                    sheet_zoom_input.set(String::from("100%"));
                    sheet_live.set(String::new());
                    rosoom_state.update(RosoomEditorState::reset);
                    shara2e7_state.update(Shara2e7EditorState::reset);
                    close_audience_popup();
                    rich.reset();
                    studio.update(StudioState::reset);
                    ime_draft.set(None);
                    export_pending.set_value(None);
                    export_refused.set_value(None);
                    export_stops.set_value(0);
                    save_refused.set(None);
                    let rtl = st.locale == Locale::Ar;
                    needs_excel_copy.set(source.needs_excel_copy());
                    check_word.set(
                        source.format == LocalFormat::Docx
                            && [b"_xmlsignatures/".as_slice(), b"word/settings.xml"]
                                .iter()
                                .any(|name| {
                                    source
                                        .original_bytes
                                        .windows(name.len())
                                        .any(|p| p.eq_ignore_ascii_case(name))
                                }),
                    );
                    greeting.set_value(Some((document().active_element(), false)));
                    let document = if source.original_bytes.is_empty() {
                        if matches!(
                            source.format,
                            LocalFormat::Docx
                                | LocalFormat::Odt
                                | LocalFormat::Markdown
                                | LocalFormat::Tsv
                                | LocalFormat::Ods
                                | LocalFormat::Odp
                                | LocalFormat::Xfdf
                                | LocalFormat::Drawio
                                | LocalFormat::Vsdx
                                | LocalFormat::Odg
                                | LocalFormat::Fodg
                                | LocalFormat::Svg
                        ) {
                            // A new document is a real one from its first keystroke.
                            DocSource::New {
                                format: source.format,
                                rtl,
                            }
                        } else {
                            DocSource::Blank { rtl }
                        }
                    } else {
                        DocSource::Bytes {
                            format: source.format,
                            bytes: Rc::from(source.original_bytes.as_slice()),
                        }
                    };
                    let shadow =
                        text.then(|| String::from_utf8_lossy(&source.original_bytes).into_owned());
                    let host = engine_host.get_value();
                    host.open(source.engine, document, shadow, source.format, st.session);
                }
                if text {
                    if let Ok(draft) = std::str::from_utf8(sup.draft_bytes()) {
                        engine_host.get_value().set_text(draft);
                    }
                }
            }
            None => {
                if is_pdf_document.get_untracked() {
                    is_pdf_document.set(false);
                }
                if is_sheet_document.get_untracked() {
                    is_sheet_document.set(false);
                }
                if is_rosoom_document.get_untracked() {
                    is_rosoom_document.set(false);
                }
                if is_shara2e7_document.get_untracked() {
                    is_shara2e7_document.set(false);
                }
                if engine_session.get_value().is_some() {
                    engine_session.set_value(None);
                    rich.reset();
                    studio.update(StudioState::reset);
                    ime_draft.set(None);
                    export_pending.set_value(None);
                    export_refused.set_value(None);
                    export_stops.set_value(0);
                    save_refused.set(None);
                    pdf_edit_pending.set(false);
                    pdf_viewer.update(WathaeqViewerState::reset);
                    pdf_search.update(WathaeqSearchState::clear);
                    pdf_semantics.update(PdfSemanticsStore::clear);
                    scrub_pdf_unlock_value();
                    clipboard.reset();
                    sheet_grid.update(JadawelGridState::reset);
                    sheet_formula.update(FormulaBarState::reset);
                    rosoom_state.update(RosoomEditorState::reset);
                    shara2e7_state.update(Shara2e7EditorState::reset);
                    close_audience_popup();
                    engine_host.get_value().close();
                }
            }
        }
        if save_lost {
            // After what is said about the document that is here now.
            set_timeout(move || say(|s| &s.save_closed), std::time::Duration::ZERO);
        }
    });
    Effect::new(move |_| {
        let view = engine_view.get();
        let Some((opener, greeted)) = greeting.get_value() else {
            return;
        };
        if word_pending() {
            return;
        }
        if view.rich {
            // Once as it opens, for what is typed before there is a page, and once with it.
            let ready = view.status == EngineStatus::Ready;
            greeting.set_value((!ready).then(|| (opener.clone(), true)));
            if ready || !greeted {
                // After the page is on screen: what is not shown takes no keyboard.
                request_animation_frame(move || rich.greet(opener.as_ref()));
            }
        } else if greeted {
            greeting.set_value(None);
            request_animation_frame(move || rich.part(opener));
        }
    });
    let engine_retry = move || engine_host.get_value().retry();
    let engine_recover = move || {
        let host = engine_host.get_value();
        if engine_view.get_untracked().status.is_terminal() {
            // A stopped worker cannot take edits. Offer them as a local file instead.
            if let Some(bundle) = host.recovery_copy() {
                if downloads
                    .offer(&bundle, "maktab-recovery.bin", "application/octet-stream")
                    .is_err()
                {
                    set_status_live.set(text_now(strings, |s| &s.save_failed));
                    set_status_assertive.set(true);
                } else {
                    say_as(text_now(strings, |s| &s.recovery_open), false);
                }
            }
        } else {
            host.recover_edits();
        }
    };
    let can_resume = Memo::new(move |_| {
        if is_pdf_document.get() {
            pdf_viewer.with(WathaeqViewerState::can_organize)
        } else if is_sheet_document.get() {
            sheet_grid.with(JadawelGridState::is_editable)
        } else if is_rosoom_document.get() {
            rosoom_state.with(RosoomEditorState::can_edit)
        } else if is_shara2e7_document.get() {
            shara2e7_state.with(Shara2e7EditorState::is_editing_mode)
        } else {
            filename.get().is_none() || editable.get() || engine_view.get().rich
        }
    });
    // The toolbar, shortcut, palette, status and action share this decision. A copy
    // of the source requires no writer. Pending input must go through its editor.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SavePlan {
        Unavailable,
        /// The engine did not write the edited document. Saving says why and asks again.
        Refused(WebErrorCode),
        NoWriter,
        RestrictedPdf,
        TruncatedSheet,
        TruncatedDeck,
        FlattenedDeck,
        ExcelCopy,
        Original,
        Session,
        /// The engine is still writing the last edits into the file.
        Settling,
        Scene(LocalFormat),
        Sheet(LocalFormat),
        Pdf,
    }
    let save_plan = Memo::new(move |_| {
        use SavePlan::*;
        export_tick.track();
        phase.track();
        filename.track();
        has_dirty_prompt.track();
        is_dirty.track();
        let sup = supervisor.read_value();
        let Some(source) = sup.active_source() else {
            return Unavailable;
        };
        let view = engine_view.get();
        let ctx = sup.command_context(is_composing.get());
        if busy.get()
            || (view.rich && rich.composing.get())
            || !is_command_enabled(
                CommandId::SaveCopy,
                crate::commands::CommandContext {
                    can_export: true,
                    ..ctx
                },
            )
        {
            return Unavailable;
        }
        let original = !source.original_bytes.is_empty();
        if is_rosoom_document.get() {
            return rosoom_state.with(|st| {
                if original
                    && !st.has_unsaved_work()
                    && !st.summary.as_ref().is_some_and(|s| s.dirty)
                {
                    Original
                } else if st.can_edit() {
                    Scene(source.format)
                } else {
                    NoWriter
                }
            });
        }
        if is_pdf_document.get() {
            if pdf_edit_pending.get() {
                return Unavailable;
            }
            return pdf_viewer.with(|v| {
                // Copying the source never accesses decrypted content. Only a
                // changed PDF must pass the organizer and writer permissions.
                if original && sup.at_original() && !v.summary.as_ref().is_some_and(|s| s.dirty) {
                    Original
                } else if v.can_organize() && v.can_export_copy() {
                    Pdf
                } else {
                    RestrictedPdf
                }
            });
        }
        if is_sheet_document.get() {
            return sheet_grid.with(|g| {
                let pending = sheet_formula.with(|f| g.has_unfinished_input(f));
                if original && sup.at_original() && !pending {
                    Original
                } else if g.is_truncated() {
                    TruncatedSheet
                } else if needs_excel_copy.get() {
                    ExcelCopy
                } else {
                    Sheet(source.format)
                }
            });
        }
        if is_shara2e7_document.get() {
            return shara2e7_state.with(|st| {
                if original
                    && !st.has_unsaved_work()
                    && !st.summary.as_ref().is_some_and(|s| s.dirty)
                {
                    Original
                } else if st.is_truncated() {
                    TruncatedDeck
                } else if st.needs_separate_copy_warning() {
                    FlattenedDeck
                } else if st.summary.as_ref().is_some_and(|s| s.editing) {
                    Scene(source.format)
                } else {
                    NoWriter
                }
            });
        }
        let settling = view.rich
            && if view.status == EngineStatus::Ready {
                view.busy
                    || rich.busy.get()
                    // Once the engine refused to write it there is nothing to wait for.
                    || (sup.engine_draft_stale() && save_refused.get().is_none())
            } else {
                // The file that is kept is without what still waits for the worker. A
                // document that opens is not changed by that.
                view.busy && !view.opening || view.drafts || rich.loose.get()
            };
        if settling {
            Settling
        } else if ctx.can_export {
            Session
        } else if sup.engine_draft_stale() {
            save_refused.get().map_or(Unavailable, Refused)
        } else {
            NoWriter
        }
    });
    let save_enabled = move || {
        !matches!(
            save_plan.get(),
            SavePlan::Unavailable
                | SavePlan::NoWriter
                | SavePlan::RestrictedPdf
                | SavePlan::TruncatedSheet
                | SavePlan::FlattenedDeck
                | SavePlan::TruncatedDeck
        )
    };
    let enabled = keep(move |cmd| {
        if cmd == CommandId::SaveCopy {
            return untrack(save_enabled);
        }
        if cmd == CommandId::KeepEditing && !can_resume.get_untracked() {
            return false;
        }
        !busy.get_untracked()
            && is_command_enabled(
                cmd,
                supervisor
                    .read_value()
                    .command_context(is_composing.get_untracked()),
            )
    });

    // Ask the engine for the file whenever the kept one is older than the document.
    let ensure_export = keep(move |asked: bool| {
        if export_pending.get_value().is_some() {
            return;
        }
        let (stale, rev) = {
            let sup = supervisor.read_value();
            (sup.engine_draft_stale(), sup.state().rev)
        };
        if stale
            && (asked
                || (export_refused.get_value() != Some(rev)
                    && export_stops.get_value() < MAX_EXPORT_STOPS))
            && engine_view.get_untracked().status == EngineStatus::Ready
            && engine_host.get_value().export_document()
        {
            export_pending.set_value(Some(rev));
        }
    });
    // Writing the whole file takes the engine's time from the typing, so it waits for a
    // pause, though not for long and not when someone wants to save.
    let export_soon = keep(move || {
        const PAUSE: f64 = 1_500.0;
        const LONGEST: f64 = 15_000.0;
        let now = js_sys::Date::now();
        let waiting = export_timer.write_value().take();
        let since = waiting.map_or(now, |(timer, since)| {
            timer.clear();
            since
        });
        if !supervisor.read_value().engine_draft_stale() {
            return;
        }
        if save_waits.get_untracked() || now - since > LONGEST {
            return ensure_export(save_waits.get_untracked());
        }
        let timer = set_timeout_with_handle(
            move || {
                export_timer.set_value(None);
                ensure_export(false);
            },
            std::time::Duration::from_millis(PAUSE as u64),
        );
        if let Ok(timer) = timer {
            export_timer.set_value(Some((timer, since)));
        }
    });
    let on_engine_event = move |event: EngineEvent| {
        // A plain note has its own text field: what the engine refuses of it is not lost.
        let harmless = engine_view.with_untracked(|view| view.rich) && !rich.event(&event);
        match event {
            EngineEvent::Advanced { table_created, .. } => {
                // A sheet or PDF edit is held by the worker only: the document has
                // unsaved work, and replacing or closing it asks first.
                let recorded = {
                    let mut sup = supervisor.write_value();
                    sup.record_engine_edit().is_ok() || sup.record_worker_edit().is_ok()
                };
                if recorded {
                    sync();
                    // Sync restores the session's last announcement, so publish
                    // the table confirmation after that update.
                    if table_created {
                        say_as(text_now(strings, |s| &s.sheet_table_created), false);
                    }
                }
                export_soon();
            }
            EngineEvent::Exported(bytes) => {
                if let Some(rev) = export_pending.write_value().take() {
                    // A file of an older revision is dropped and asked for again.
                    let _ = supervisor.write_value().record_engine_draft(rev, bytes);
                    set_is_dirty.set(supervisor.read_value().has_unsaved());
                }
                save_refused.set(None);
                export_stops.set_value(0);
                export_soon();
            }
            EngineEvent::Rejected(_) if save_waits.get_untracked() && !harmless => {
                // The file would be without what the user typed before the save.
                save_waits.set(false);
                // After the notice about the edit, which would take its place.
                let kept = rich.draft.with_untracked(Option::is_some);
                let why = strings.with_untracked(|s| {
                    let edit = if kept {
                        &s.rich_untaken
                    } else {
                        &s.rich_rejected
                    };
                    format!("{edit} {}", s.save_failed)
                });
                set_timeout(move || announce_error(why), std::time::Duration::ZERO);
            }
            EngineEvent::ExportFailed(code) => {
                let refused = export_pending.write_value().take();
                // One that stopped while writing gets another try once it is back.
                let stopped = code == WebErrorCode::Trap;
                export_refused.set_value(refused.filter(|_| !stopped));
                export_stops.update_value(|stops| *stops = if stopped { *stops + 1 } else { 0 });
                let again = stopped && export_stops.get_value() < MAX_EXPORT_STOPS;
                let asked = save_waits.get_untracked();
                if asked {
                    save_waits.set(false);
                }
                // A worker that stopped is started again and asked again, once. Anything else is
                // said once and to everyone who saves, and stays beside the save button
                // until a file is made.
                let news = save_refused.get_untracked() != Some(code);
                if !again && engine_view.get_untracked().rich && (news || asked) {
                    save_refused.set(Some(code));
                    announce_error(
                        strings.with_untracked(|s| semantics::refusal_text(code, s).to_owned()),
                    );
                } else if asked {
                    say(|s| &s.save_failed);
                }
            }
            _ => {}
        }
        engine_saved.set(!supervisor.read_value().engine_draft_stale());
        export_tick.update(|tick| *tick = tick.wrapping_add(1));
    };
    // Events are handled after the host is done, so a handler may call back into it.
    engine_host
        .get_value()
        .set_events(move |event| spawn_local(async move { on_engine_event(event) }));
    Effect::new(move |_| {
        let view = engine_view.get();
        if rich.status(view) && !save_waits.get_untracked() {
            // After why it is only read, which would take its place. A save that waits
            // says it itself.
            // One that did not open can still be opened with Retry.
            let why = if view.status.is_terminal() {
                text_now(strings, |s| &s.rich_not_opened)
            } else {
                text_now(strings, |s| &s.rich_unopened)
            };
            set_timeout(move || announce_error(why), std::time::Duration::ZERO);
        }
        let changed = {
            let mut sup = supervisor.write_value();
            let was = sup.engine_writer();
            sup.set_engine_writer(view.rich && !view.opening);
            was != sup.engine_writer()
        };
        if changed {
            sync();
        }
        if view.status == EngineStatus::Ready {
            export_soon();
        } else {
            // A restarted worker never answers the old request.
            export_pending.set_value(None);
        }
        engine_saved.set(!supervisor.read_value().engine_draft_stale());
        export_tick.update(|tick| *tick = tick.wrapping_add(1));
        // Edits moved on, or wait for the user's choice.
        settle_sheet();
    });
    Effect::new(move |was: Option<bool>| {
        let edited = engine_view.get().rich;
        if edited {
            set_is_composing.set(rich.composing.get());
        } else if was == Some(true) {
            // It is only read, or did not open: the word that was composed for it is over.
            set_is_composing.set(false);
        }
        edited
    });
    Effect::new(move |_| {
        let Some((notice, count)) = rich.notice.get() else {
            return;
        };
        let text =
            strings.with_untracked(|s| semantics::notice_text(notice, s, locale.get_untracked()));
        if save_waits.get_untracked()
            && matches!(notice, Notice::Rejected | Notice::OverTable | Notice::Unset)
        {
            // The page refused it itself. The file would be without it, as after a refusal of
            // the engine.
            save_waits.set(false);
            return announce_error(strings.with_untracked(|s| {
                let edit = match notice {
                    Notice::OverTable => &s.rich_over_table,
                    Notice::Unset => &s.rich_unset,
                    _ => &s.rich_rejected,
                };
                format!("{edit} {}", s.save_failed)
            }));
        }
        if let Some(text) = text {
            // Said, not shown. A repeat differs by an invisible mark, so it is said again.
            let mark = if count % 2 == 0 { "" } else { "\u{200B}" };
            rich.said.set(format!("{text}{mark}"));
            return;
        }
        say(match notice {
            Notice::Conflict => |s| &s.ime_conflict,
            Notice::TooLong => |s| &s.rich_too_long,
            Notice::OverTable => |s| &s.rich_over_table,
            Notice::Unset => |s| &s.rich_unset,
            Notice::Untaken => |s| &s.rich_untaken,
            Notice::Uncopied => |s| &s.rich_uncopied,
            Notice::Waiting => |s| &s.rich_waiting,
            Notice::Full => |s| &s.rich_full,
            _ => |s| &s.rich_rejected,
        });
    });
    // A document that is only read says why when it opens, as the desktop app does.
    let held = Memo::new(move |_| engine_view.get().held);
    Effect::new(move |_| {
        if let Some(reason) = held.get() {
            if rich.draft.with_untracked(Option::is_some) {
                // It comes a message later than that the document is only read. By then it is
                // said that what was typed is not in it, which has to stay. Why is on the page.
                return;
            }
            let text =
                strings.with_untracked(|s| semantics::reading_text(Some(reason), s).to_owned());
            announce(
                set_status_live,
                set_status_assertive,
                set_toast_message,
                text,
                false,
            );
        }
    });
    let engine_mode = move || {
        let view = engine_view.get();
        let editing = (view.rich && !view.opening)
            || (is_pdf_document.get() && pdf_viewer.with(WathaeqViewerState::can_organize))
            || (is_rosoom_document.get() && rosoom_state.with(RosoomEditorState::can_edit))
            || (is_shara2e7_document.get()
                && shara2e7_state.with(Shara2e7EditorState::is_editing_mode))
            || (is_sheet_document.get() && sheet_grid.with(JadawelGridState::is_editable));
        semantics::mode(view.active, editing, editable.get())
    };
    let on_canvas_click = move |ev: ev::MouseEvent| {
        if is_sheet_document.get_untracked() {
            let Some(el) = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            else {
                return;
            };
            let rect = el.get_bounding_client_rect();
            let x = (ev.client_x() as f64 - rect.left()).round() as i32;
            let y = (ev.client_y() as f64 - rect.top()).round() as i32;
            let click = SheetInput::Click {
                x,
                y,
                width: rect.width().round() as u32,
                extend: ev.shift_key(),
            };
            // The click takes its turn after what came before it. Only the worker can say
            // which cell is there; the queue keeps its turn until it does.
            let effects = sheet_step(sheet_grid, sheet_formula, |g, f| {
                g.input(f, click, local_civil_date())
            });
            let finish_first = effects.contains(&SheetEffect::FinishFirst);
            run_sheet_effects(effects);
            if !finish_first {
                focus_sheet_grid();
            }
        }
    };
    // A document takes the press itself: the selection starts there. While a fitted page glides,
    // the picture of it goes out of view before the next one is there, and what is under the
    // finger is the stage. A page with room has the bar of the stage beside it.
    let takes_press = move |ev: &web_sys::Event| {
        let view = engine_view.get_untracked();
        view.rich
            && (view.fit.is_narrow()
                || ev
                    .target()
                    .is_some_and(|t| t.is_instance_of::<web_sys::HtmlCanvasElement>()))
    };
    // A diagram is drawn at its zoom from the page point at the top left corner; the
    // first one keeps the page fitted to the canvas when asked.
    Effect::new(move |_| {
        if !is_rosoom_document.get() {
            return;
        }
        let (page, fit, t) = rosoom_state.with(|st| {
            (
                st.active_page_summary().map(|p| {
                    (
                        p.index,
                        f32::from_bits(p.width_bits),
                        f32::from_bits(p.height_bits),
                    )
                }),
                st.fit_pending,
                st.transform,
            )
        });
        let Some((page, page_w, page_h)) = page else {
            return;
        };
        if fit {
            let (w, h) = canvas_css_size();
            rosoom_state.update(|st| {
                st.transform.fit(page_w, page_h, w, h);
                st.fit_pending = false;
            });
            return;
        }
        engine_host
            .get_value()
            .set_scene_view(page, t.zoom, t.pan_x, t.pan_y);
    });
    let pinch = scene_surface.fingers;
    let pinch_move = move |ev: &ev::PointerEvent| -> bool {
        if pinch.with_value(Vec::len) < 2 {
            return false;
        }
        let Some((x, y)) = finger_place(ev) else {
            return false;
        };
        let Some((before, after)) = pinch
            .try_update_value(|p| {
                let i = p.iter().position(|(id, _, _)| *id == ev.pointer_id())?;
                let other = p
                    .iter()
                    .find(|(id, _, _)| *id != ev.pointer_id())
                    .copied()?;
                let (_, ox, oy) = other;
                let (_, px, py) = p[i];
                p[i] = (ev.pointer_id(), x, y);
                Some(((px, py, ox, oy), (x, y, ox, oy)))
            })
            .flatten()
        else {
            return false;
        };
        let span = |(ax, ay, bx, by): (f32, f32, f32, f32)| {
            let apart = distance((ax - bx).into(), (ay - by).into()) as f32;
            (apart, (ax + bx) * 0.5, (ay + by) * 0.5)
        };
        let (d0, mx0, my0) = span(before);
        let (d1, mx1, my1) = span(after);
        if d0 < 1.0 {
            return true;
        }
        rosoom_state.update(|st| {
            if let (Ok(from), Ok(to)) = (ScenePoint::new(mx0, my0), ScenePoint::new(mx1, my1)) {
                let _ = st.transform.pinch(d1 / d0, from, to);
            }
        });
        true
    };
    let pinch_up = move |pointer: i32| {
        pinch.update_value(|p| p.retain(|(id, _, _)| *id != pointer));
    };
    let on_canvas_wheel = move |ev: ev::WheelEvent| {
        if is_sheet_document.get_untracked() {
            ev.prevent_default();
            let dx = ev.delta_x().round() as i32;
            let dy = ev.delta_y().round() as i32;
            sheet_grid.update(|g| g.scroll_by(dx, dy));
            sync_sheet_viewport();
            return;
        }
        if is_rosoom_document.get_untracked() {
            ev.prevent_default();
            let unit = match ev.delta_mode() {
                1 => 16.0,
                2 => 400.0,
                _ => 1.0,
            };
            let (dx, dy) = (ev.delta_x() * unit, ev.delta_y() * unit);
            let rect = ev
                .current_target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                .map(|el| el.get_bounding_client_rect());
            let at = rect.and_then(|r| {
                ScenePoint::new(
                    (f64::from(ev.client_x()) - r.left()) as f32,
                    (f64::from(ev.client_y()) - r.top()) as f32,
                )
                .ok()
            });
            rosoom_state.update(|st| {
                let t = &mut st.transform;
                if ev.ctrl_key() || ev.meta_key() {
                    // Ctrl+wheel, and a pinch on a touchpad, zoom around the pointer.
                    let factor = js_sys::Math::exp(-dy * 0.002).clamp(0.5, 2.0) as f32;
                    if let Some(at) = at {
                        let _ = t.zoom_at(factor, at);
                    }
                } else {
                    let (dx, dy) = if ev.shift_key() && dx == 0.0 {
                        (dy, 0.0)
                    } else {
                        (dx, dy)
                    };
                    let _ = t.pan_by(dx as f32 / t.zoom, dy as f32 / t.zoom);
                }
            });
        }
    };
    // Heard on the stage and in the margin around it, and not only on the picture of a
    // document, which can be on its way under the pointer. The outline beside it scrolls itself.
    let on_document_wheel = move |ev: ev::WheelEvent| {
        // The browser zooms, also for two fingers on a trackpad.
        if ev.ctrl_key() || ev.meta_key() {
            return;
        }
        let view = engine_view.get_untracked();
        let around = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|el| {
                el.matches("#enginePanel, #pdfViewport, #pdfViewport *")
                    .unwrap_or(false)
            });
        if view.rich && around {
            let delta = (ev.delta_y() / view.fit.zoom).clamp(-2000.0, 2000.0) as i32;
            rich.leave();
            engine_host
                .get_value()
                .scroll_to(view.scroll.saturating_add(delta));
        }
    };

    // Say whether anything is not part of the document yet, just before it may be
    // replaced or closed: then the user is asked first.
    let note_loose_work = keep(move || {
        let view = engine_view.get_untracked();
        let loose = (is_sheet_document.get_untracked()
            && sheet_grid
                .with_untracked(|g| sheet_formula.with_untracked(|f| g.has_unfinished_input(f))))
            || pdf_edit_pending.get_untracked()
            || is_composing.get_untracked()
            // The mark for these follows only after the event that made the edit.
            || (is_rosoom_document.get_untracked()
                && (rosoom_state.with_untracked(RosoomEditorState::has_unsaved_work)
                    || has_begun()))
            || (is_shara2e7_document.get_untracked()
                && (shara2e7_state.with_untracked(Shara2e7EditorState::has_unsaved_work)
                    || has_begun()))
            // Letters can wait in the page before the engine hears of them.
            || rich.loose.get_untracked()
            // A word the document did not take is only in the box beside it.
            || ime_draft.with_untracked(Option::is_some)
            || (view.active && (view.busy || view.drafts));
        supervisor.write_value().set_loose_work(loose);
    });
    let changed_document = keep(move |handle| {
        downloads.clear();
        active_handle.set_value(handle);
        pending_index.set_value(None);
    });
    let leave_out = move |why, name: &str| {
        left_out
            .write_value()
            .push((why, sanitize_display_filename(name)));
    };
    let say_left_out = keep(move || {
        if enabled(CommandId::OpenFile) && !chosen_meanwhile.read_value().is_empty() {
            // These open next, and what is said now would be gone at once.
            return;
        }
        let (mut said, urgent) = unsaid.write_value().take().unwrap_or_default();
        let left = std::mem::take(&mut *left_out.write_value());
        for why in [
            LeftOut::Unusable,
            LeftOut::Unreadable,
            LeftOut::NoRoom,
            LeftOut::Twice,
            LeftOut::Cancelled,
        ] {
            let names: Vec<_> = left
                .iter()
                .filter(|(reason, _)| *reason == why)
                .map(|(_, name)| name.clone())
                .collect();
            if names.is_empty() {
                continue;
            }
            let text = text_now(
                strings,
                match why {
                    LeftOut::Unusable => |s| &s.toast_unsupported,
                    LeftOut::Unreadable => |s| &s.open_unreadable,
                    LeftOut::NoRoom => |s| &s.open_no_room,
                    LeftOut::Twice => |s| &s.open_twice,
                    LeftOut::Cancelled => |s| &s.open_stopped,
                },
            );
            if !said.is_empty() {
                said.push_str(if said.ends_with('.') { " " } else { ". " });
            }
            said.push_str(
                &text
                    .replace("{max}", &MAX_QUEUE.to_string())
                    .replace("{files}", &name_files(&names)),
            );
        }
        if !said.is_empty() {
            seen_message.set(Some(said.clone()));
            say_as(said, urgent || !left.is_empty());
        }
    });
    let activate = keep(move |index: usize| {
        if !enabled(CommandId::OpenFile) {
            if busy.get_untracked() {
                say(|s| &s.save_busy);
            }
            return;
        }
        let Some(item) = queue.with_value(|q| q.get(index).cloned()) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let source = item.load(reading).await;
            busy.set(false);
            if !enabled(CommandId::OpenFile) {
                // It stays in the queue, where it can be seen and opened.
                sync();
                say_left_out();
                return;
            }
            note_loose_work();
            let opened = source.and_then(|src| supervisor.write_value().enqueue_sources([src]));
            if opened.is_ok() && supervisor.read_value().pending_replace().is_some() {
                // Keep the invoking control and its file alive if the user cancels.
                pending_index.set_value(Some(index));
            } else {
                queue.write_value().remove(index);
                match opened {
                    Ok(()) => changed_document(if item.recovery() { None } else { item.handle }),
                    Err(code) => leave_out(code.into(), &item.file.name()),
                }
            }
            sync();
            say_left_out();
            if opened.is_err() || pending_index.get_value().is_none() {
                invoker.set_value(None);
                restore_focus();
            }
        });
    });
    let ingest = keep(move |files: Vec<Candidate>| {
        let Some(newest) = files.first() else {
            // None of what was picked could be had. While the page is busy it is said later.
            if enabled(CommandId::OpenFile) && !left_out.read_value().is_empty() {
                say_left_out();
            }
            return;
        };
        if !enabled(CommandId::OpenFile) {
            // Their turn comes when that is done. What was chosen last is what is wanted now:
            // it opens, and the others are listed as waiting.
            let name = isolate_bidi_text(&newest.file.name());
            chosen_meanwhile.write_value().splice(0..0, files);
            let waits = text_now(strings, |s| &s.open_waits).replace("{file}", &name);
            seen_message.set(Some(waits.clone()));
            say_as(waits, false);
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let active = supervisor
                .read_value()
                .active_source()
                .map_or(0, |s| s.original_bytes.len() as u64);
            let reserved = queue.with_value(|q| q.iter().map(Candidate::size).sum::<u64>());
            let mut remaining = DEFAULT_SESSION_MEMORY_ALLOWANCE.saturating_sub(active + reserved);
            // The first of these files opens, not one that has waited since before.
            let mut first = queue.read_value().len();
            let mut admitted = false;
            let mut cancelled = false;
            for file in files {
                let name = file.file.name();
                if cancelled {
                    leave_out(LeftOut::Cancelled, &name);
                    continue;
                }
                let waiting = queue.with_value(|q| q.iter().cloned().collect::<Vec<_>>());
                let taken = match file.place_in(&waiting, first, reading).await {
                    Ok(Some(index)) if index >= first => Err(LeftOut::Twice),
                    Ok(None) if waiting.len() >= MAX_QUEUE => Err(LeftOut::NoRoom),
                    Ok(place) => {
                        // One that waited since before is chosen again now, and gives its room.
                        let room = remaining + place.map_or(0, |index| waiting[index].size());
                        let taken = file.admit(room, reading).await;
                        taken.map(|()| (place, room)).map_err(LeftOut::from)
                    }
                    Err(code) => Err(code.into()),
                };
                match taken {
                    Ok((place, room)) => {
                        remaining = room - file.size();
                        let mut waiting = queue.write_value();
                        if let Some(index) = place {
                            waiting.remove(index);
                            first -= 1;
                        }
                        waiting.push_back(file);
                        admitted = true;
                    }
                    Err(why) => {
                        // Cancel is for all that was chosen. What was read before is listed.
                        cancelled = why == LeftOut::Cancelled;
                        leave_out(why, &name);
                    }
                }
            }
            busy.set(false);
            if admitted && !cancelled && enabled(CommandId::OpenFile) {
                activate(first);
            } else {
                sync();
                say_left_out();
            }
        });
    });
    let drain_chosen = keep(move || {
        if enabled(CommandId::OpenFile) {
            let files = std::mem::take(&mut *chosen_meanwhile.write_value());
            ingest(files);
        }
    });
    Effect::new(move |_| {
        // Not before a question about the open document is answered, or a word finished.
        busy.track();
        has_dirty_prompt.track();
        is_composing.track();
        phase.track();
        drain_chosen();
    });
    let ingest_list = keep(move |files: web_sys::FileList, mode| {
        ingest(
            (0..files.length())
                .filter_map(|idx| files.get(idx))
                .map(|file| Candidate {
                    file,
                    handle: None,
                    mode,
                })
                .collect(),
        );
    });
    // A file that was chosen meanwhile opens now. How the save of this one ended is said
    // again after that, with its name.
    let keep_said = move || {
        if chosen_meanwhile.read_value().is_empty() {
            return;
        }
        let name = filename.get_untracked().unwrap_or_default();
        if let Some(said) = toast_message.get_untracked() {
            let said = format!("{}: {said}", isolate_bidi_text(&name));
            unsaid.set_value(Some((said, status_assertive.get_untracked())));
        }
    };
    let report_picker_error = move |err: JsValue| {
        let code = picker_error(&err);
        if code != WebErrorCode::Cancelled {
            tracing::warn!(
                name: "file.pick",
                picker_mode = PickerMode::Fsa.as_str(),
                outcome = "failed",
                code = code.as_str(),
                "file picker failed"
            );
            say(|s| &s.picker_failed);
        }
        code != WebErrorCode::Cancelled
    };
    // A file can be chosen at any time. It opens when that is possible, see `ingest`.
    let trigger_open_picker = keep(move || {
        if picking.get_value() {
            return say(|s| &s.save_busy);
        }
        remember_focus();
        let Some(result) = picker("showOpenFilePicker", None) else {
            if let Some(input) = file_input_ref.get_untracked() {
                input.click();
            }
            return;
        };
        picking.set_value(true);
        spawn_local(async move {
            let files = picked(result).await;
            picking.set_value(false);
            match files {
                Ok(picked) => {
                    for name in picked.beyond {
                        leave_out(LeftOut::NoRoom, &name);
                    }
                    for name in picked.unreadable {
                        leave_out(LeftOut::Unreadable, &name);
                    }
                    ingest(picked.files);
                }
                Err(err) => {
                    report_picker_error(err);
                }
            }
        });
    });

    let save_reason = keep(move || {
        let text = move |pick: Pick| Some(text_live(strings, pick));
        let ar = locale.get() == Locale::Ar;
        match save_plan.get() {
            SavePlan::Refused(code) => {
                Some(strings.with(|s| semantics::refusal_text(code, s).to_owned()))
            }
            SavePlan::NoWriter => text(|s| &s.binary_draft),
            SavePlan::RestrictedPdf => text(|s| &s.pdf_save_refused),
            SavePlan::TruncatedSheet => text(|s| &s.sheet_export_refused),
            SavePlan::FlattenedDeck => text(|s| &s.shara2e7_flattened_warning),
            SavePlan::TruncatedDeck => Some(
                if ar {
                    "تعذر حفظ العرض المعدّل لأنه لم يُفتح بالكامل"
                } else {
                    "Only part of the presentation opened. Saving changes would lose content."
                }
                .to_owned(),
            ),
            SavePlan::ExcelCopy => Some(
                if ar {
                    "ستُحفظ النسخة المعدّلة كملف Excel ‏(.xlsx)."
                } else {
                    "The edited copy will be saved as an Excel file (.xlsx)."
                }
                .to_owned(),
            ),
            _ => None,
        }
    });
    // The save goes on by itself, or ends with a message.
    let wait_to_save = move || {
        save_kept.set_value(rich.draft.get_untracked());
        save_waits.set(true);
    };
    let say_blocked = move |block: SaveBlock| {
        say(match block {
            SaveBlock::UnfinishedWord => |s| &s.save_finish_word,
            SaveBlock::Unrecorded => |s| &s.save_failed,
            SaveBlock::Question => |s| &s.save_answer_first,
            SaveBlock::Recovering => |s| &s.recovery_hint,
            SaveBlock::Busy => |s| &s.save_busy,
            SaveBlock::Waiting => |s| &s.save_waits,
        });
    };
    // Saving is not possible now. Either it is in a moment, or the user is told why not.
    let save_later = move || {
        let ctx = supervisor.read_value().command_context(false);
        if !ctx.has_document {
            return;
        }
        if let Some(block) =
            save_block(ctx, false, busy.get_untracked(), save_waits.get_untracked())
        {
            return say_blocked(block);
        }
        if save_plan.get_untracked() == SavePlan::Unavailable {
            wait_to_save();
        } else if let Some(why) = untrack(save_reason) {
            announce_error(why);
        }
    };
    let trigger_save_copy = keep(move || {
        // A size or a font the user has not left yet belongs in the file.
        crate::scene_format::finish_begun();
        crate::studio_views::finish_typing();
        if studio.try_update_untracked(StudioState::hold_save) == Some(true) {
            // It goes on once the worker has looked at what was typed into a form.
            return;
        }
        let waited = save_waited.get_value();
        save_waited.set_value(false);
        if !enabled(CommandId::SaveCopy) {
            return save_later();
        }
        remember_focus();
        match save_plan.get_untracked() {
            SavePlan::Original => {
                let sup = supervisor.read_value();
                if let Some(source) = sup.active_source() {
                    if downloads
                        .offer(
                            &source.original_bytes,
                            &suggested_name(source),
                            source.format.mime_type(),
                        )
                        .is_ok()
                    {
                        sheet_grid.update(|g| g.on_original_saved(source.format));
                        say_offered();
                    } else {
                        say(|s| &s.save_failed);
                    }
                }
                return;
            }
            SavePlan::Pdf => {
                let format = supervisor
                    .read_value()
                    .active_source()
                    .map_or(LocalFormat::Pdf, |source| source.format);
                if engine_host.get_value().export(format).is_err() {
                    say(|s| &s.save_failed);
                }
                return;
            }
            SavePlan::ExcelCopy => {
                if let Some(message) = untrack(save_reason) {
                    if agreed(&message) {
                        sheet_input(SheetInput::Save(LocalFormat::Xlsx));
                    }
                }
                return;
            }
            SavePlan::Sheet(format) => {
                sheet_input(SheetInput::Save(format));
                return;
            }
            SavePlan::Scene(format) => {
                export_scene.with_value(|f| f(format));
                return;
            }
            SavePlan::Settling => {
                wait_to_save();
                return ensure_export(true);
            }
            SavePlan::Refused(code) => {
                // Tried once more, and saved if it goes. If not, the answer says why.
                ensure_export(true);
                if export_pending.get_value().is_some() {
                    wait_to_save();
                } else {
                    announce_error(
                        strings.with_untracked(|s| semantics::refusal_text(code, s).to_owned()),
                    );
                }
                return;
            }
            // Edits from before a restart wait for a decision and are not in the file.
            SavePlan::Session if engine_view.with_untracked(|v| v.rich && v.drafts) => {
                return announce_save_failed();
            }
            SavePlan::Session => {}
            _ => return,
        }
        let Some(name) = supervisor.read_value().active_source().map(suggested_name) else {
            return;
        };
        // Input and drop sources have no handle to prove a chosen file is distinct. A save
        // that waited may come too late for a picker: then it is a download.
        let handle = active_handle
            .get_value()
            .filter(|_| !waited || may_open_picker());
        let selection = handle.and_then(|original| {
            picker("showSaveFilePicker", Some(&name)).map(|result| (original, result))
        });
        if let Some((original, result)) = selection {
            busy.set(true);
            spawn_local(async move {
                let result = match picker_result(result).await {
                    Ok(handle) => save_to_handle(supervisor, handle, original, is_composing).await,
                    Err(err) => {
                        if report_picker_error(err) {
                            keep_said();
                        }
                        busy.set(false);
                        drain_chosen();
                        return;
                    }
                };
                sync();
                match result {
                    Err(SaveOutcome::RedirectedToCopy) => say(|s| &s.toast_redirected_copy),
                    Err(SaveOutcome::Failed(_) | SaveOutcome::Cancelled) => {
                        say(|s| &s.save_failed);
                    }
                    Ok(SaveOutcome::Written(_)) => say_saved(|s| &s.toast_saved),
                    _ => {}
                }
                keep_said();
                busy.set(false);
                // Hand off synchronously. The picker queue is non-reactive and an effect
                // can coalesce the two busy transitions in the same browser turn.
                drain_chosen();
            });
            return;
        }
        let prepared = supervisor
            .write_value()
            .prepare_save(SaveDestination::DownloadFallback);
        let refused = matches!(prepared, PreparedSave::Outcome(_));
        let mut offered = false;
        if let PreparedSave::DownloadOffered {
            ticket,
            filename,
            mime_type,
            bytes,
        } = prepared
        {
            let outcome = if downloads.offer(&bytes, &filename, mime_type).is_ok() {
                SaveOutcome::DownloadOffered {
                    filename,
                    mime_type,
                    byte_len: bytes.len(),
                }
            } else {
                SaveOutcome::Failed(WebErrorCode::Permission)
            };
            offered = matches!(outcome, SaveOutcome::DownloadOffered { .. });
            supervisor.write_value().complete_save(ticket, outcome);
        }
        sync();
        if refused {
            say(|s| &s.save_failed);
        } else if offered {
            say_offered();
        }
    });
    Effect::new(move |_| {
        export_tick.track();
        let ready = match save_plan.get() {
            SavePlan::Unavailable | SavePlan::Settling => false,
            // Asked once more already: the answer decides.
            SavePlan::Refused(_) => export_pending.get_value().is_none(),
            _ => true,
        };
        let kept = rich
            .draft
            .with(|kept| kept.is_some() && *kept != save_kept.get_value());
        let (held, stopped, edited) =
            engine_view.with(|v| (v.drafts, v.status.is_terminal(), v.rich));
        if !save_waits.get() || !(ready || kept || held || stopped) {
            return;
        }
        if !edited && rich.loose.get() && rich.draft.with(Option::is_none) {
            // It is only read, and what was typed for it is on its way to the review.
            return;
        }
        save_waits.set(false);
        if kept {
            // What was typed before the save found no place in the document.
            let why = strings.with_untracked(|s| {
                let kept = if edited {
                    &s.rich_untaken
                } else if stopped {
                    &s.rich_not_opened
                } else {
                    &s.rich_unopened
                };
                format!("{kept} {}", s.save_failed)
            });
            // After the notice about the text, which would take its place.
            set_timeout(move || announce_error(why), std::time::Duration::ZERO);
            return;
        }
        if held || stopped {
            // The file would miss the last edits, or nothing can write it.
            return announce_save_failed();
        }
        save_waited.set_value(true);
        spawn_local(async move { trigger_save_copy() });
    });
    let launch_named = keep(move |engine, name: &'static str| {
        if !enabled(CommandId::LaunchEngine(engine)) {
            return;
        }
        remember_focus();
        note_loose_work();
        if supervisor.write_value().launch_engine(engine, name).is_ok() {
            if supervisor.read_value().pending_replace().is_none() {
                changed_document(None);
            } else {
                pending_index.set_value(None);
            }
        }
        sync();
    });
    let launch_engine_action = move |engine| launch_named(engine, default_app_filename(engine));
    let keep_editing_action = keep(move || {
        if !enabled(CommandId::KeepEditing) {
            return;
        }
        if supervisor.read_value().active_source().is_none() {
            // A quick note is plain text. A new document comes from the app itself.
            launch_named(WebEngine::Nosos, "Untitled.txt");
        }
        // After the editor is on screen: a surface that is not shown takes no focus.
        request_animation_frame(move || {
            if is_sheet_document.get_untracked() {
                focus_sheet_grid();
            } else if is_pdf_document.get_untracked()
                || is_shara2e7_document.get_untracked()
                || is_rosoom_document.get_untracked()
            {
                focus_by_id("pdfViewport");
            } else if engine_view.get_untracked().rich {
                rich.focus();
            } else if let Some(area) = editor_ref.get_untracked() {
                let _ = area.focus();
            }
        });
    });
    let toggle_locale_action = move |next| {
        supervisor.write_value().set_locale(next);
        sync();
    };

    let on_file_input_change = move |ev: ev::Event| {
        if let Some(input) = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
        {
            if let Some(files) = input.files() {
                ingest_list(files, PickerMode::Input);
            }
            input.set_value("");
        }
    };
    let on_drop = move |ev: ev::DragEvent| {
        ev.prevent_default();
        set_is_dragover.set(false);
        if let Some(files) = ev.data_transfer().and_then(|dt| dt.files()) {
            remember_focus();
            ingest_list(files, PickerMode::Drop);
        }
    };
    // Keep the last committed value separate from the browser's IME preedit.
    let commit_text = keep(move |value: String| {
        if !editable.get_untracked() || editor_text.with_untracked(|last| *last == value) {
            set_is_composing.set(false);
            return;
        }
        let result = supervisor.write_value().record_textarea_input(value);
        if result.is_ok() {
            set_is_composing.set(false);
            sync();
        } else {
            // Never save or navigate away from a visible, uncommitted value.
            set_is_composing.set(true);
            say(|s| &s.save_failed);
        }
    });
    // Dropping pending edits puts the worker's text back into the editor, so the
    // shell and the preview agree again.
    let engine_discard = move || {
        let held = move || engine_view.with_untracked(|view| view.drafts);
        let had = held();
        if let Some(text) = engine_host.get_value().discard_edits() {
            surface_undoable.set_value(Some(text.clone()));
            commit_text(text);
        }
        if had && !held() {
            rosoom_state.update(RosoomEditorState::edits_discarded);
            shara2e7_state.update(Shara2e7EditorState::edits_discarded);
        }
    };
    let engine_checkpoint = move || engine_host.get_value().checkpoint();
    // The reconciler decides whether an event commits. The committed value is the
    // whole surface text, and the engine receives its difference as one edit.
    let settle = keep(move |outcome: Outcome, value: String| match outcome {
        Outcome::Ignore => set_is_composing.set(reconciler.read_value().is_composing()),
        Outcome::Commit { .. } => commit_text(value),
        Outcome::Conflict { draft, .. } => {
            // The text changed under the composition, so nothing is committed. The
            // draft is kept outside the document, the surface goes back to the
            // committed text, and the user is told.
            ime_draft.set(Some(draft));
            if let Some(area) = editor_ref.get_untracked() {
                surface_writing.set_value(true);
                write_surface(&area, &editor_text.get_untracked(), true);
                surface_writing.set_value(false);
            }
            set_is_composing.set(reconciler.read_value().is_composing());
            say(|s| &s.ime_conflict);
        }
    });
    // One review bar for both surfaces: the caret overlay of a document edited in
    // place, and the plain text surface.
    let (rich_draft, rich_busy, rich_surface) = (rich.draft, rich.busy, rich.surface);
    // Also for one that turned out to be only read, with what was typed before that was known.
    let on_page = move || engine_view.get().rich || rich_draft.with(Option::is_some);
    let draft_shown = Signal::derive(move || {
        if on_page() {
            rich_draft.get()
        } else {
            ime_draft.get()
        }
    });
    let draft_blocked = Signal::derive(move || {
        if on_page() {
            // Behind a tap that is looked up it waits, as the buttons of the toolbar do.
            !engine_view.get().rich
                || !rich.on_way.get() && (rich_busy.get() || rich_surface.with(Option::is_none))
        } else {
            !editable.get() || is_composing.get()
        }
    });
    let apply_draft = move || {
        if untrack(on_page) {
            return rich.apply_draft();
        }
        let Some(area) = editor_ref.get_untracked() else {
            return;
        };
        if !editable.get_untracked() || reconciler.read_value().is_composing() {
            return;
        }
        let Some(draft) = ime_draft.get_untracked() else {
            return;
        };
        // At the selection of the surface, snapped so no cluster is cut.
        let text = editor_text.get_untracked();
        let index = GraphemeIndex::new(&text);
        let start = area.selection_start().ok().flatten().unwrap_or(0);
        let end = area.selection_end().ok().flatten().unwrap_or(start);
        let from = index.snap_utf16(start.min(end), Snap::Back).utf8 as usize;
        let to = index.snap_utf16(start.max(end), Snap::Forward).utf8 as usize;
        let mut value = String::with_capacity(text.len() + draft.len());
        value.push_str(&text[..from]);
        value.push_str(&draft);
        value.push_str(&text[to.max(from)..]);
        ime_draft.set(None);
        surface_undoable.set_value(Some(value.clone()));
        commit_text(value);
        let _ = area.focus();
    };
    let discard_draft = move || {
        if untrack(on_page) {
            rich.discard_draft();
        } else {
            ime_draft.set(None);
            if let Some(area) = editor_ref.get_untracked() {
                let _ = area.focus();
            }
        }
    };
    let on_composition_start = move |_: ev::CompositionEvent| {
        editor_text.with_untracked(|text| {
            reconciler.write_value().start(text, text_rev.get_value());
        });
        set_is_composing.set(true);
    };
    // The surface shows the committed text. Never through the value property while
    // the user types: that would drop the browser's undo history at each keystroke.
    Effect::new(move |_| {
        let text = editor_text.get();
        let Some(area) = editor_ref.get() else {
            return;
        };
        let undoable = surface_undoable.get_value().as_deref() == Some(text.as_str());
        surface_undoable.set_value(None);
        surface_writing.set_value(true);
        write_surface(&area, &text, undoable);
        surface_writing.set_value(false);
    });
    let on_editor_input = move |ev: ev::Event| {
        if surface_writing.get_value() {
            return;
        }
        let value = event_target_value(&ev);
        let outcome =
            editor_text.with_untracked(|text| reconciler.write_value().input(&value, text));
        settle(outcome, value);
    };
    let on_composition_end = move |ev: ev::CompositionEvent| {
        let value = event_target_value(&ev);
        let outcome = editor_text.with_untracked(|text| {
            reconciler
                .write_value()
                .end(&value, text, text_rev.get_value(), is_rtl_text(&value))
        });
        settle(outcome, value);
    };
    // Focus leaving the surface ends an open composition with what is visible.
    let on_editor_blur = move |ev: ev::FocusEvent| {
        if !reconciler.read_value().is_composing() {
            return;
        }
        let value = event_target_value(&ev);
        let outcome = editor_text.with_untracked(|text| {
            reconciler
                .write_value()
                .blur(&value, text, text_rev.get_value(), is_rtl_text(&value))
        });
        settle(outcome, value);
    };
    let on_confirm_replace = move |_: ev::MouseEvent| {
        if is_composing.get_untracked() || busy.get_untracked() {
            return;
        }
        if supervisor.write_value().confirm_replace_dirty().is_ok() {
            let handle = pending_index
                .write_value()
                .take()
                .and_then(|index| queue.write_value().remove(index))
                .filter(|item| !item.recovery())
                .and_then(|item| item.handle);
            changed_document(handle);
            // The previous document or queue button is no longer the focus target.
            invoker.set_value(None);
        }
        sync();
        restore_focus();
    };
    let on_cancel_replace = move |_: ev::MouseEvent| {
        supervisor.write_value().cancel_replace_dirty();
        pending_index.set_value(None);
        sync();
        restore_focus();
    };
    let close_to_launcher = keep(move || {
        note_loose_work();
        let requested = supervisor.write_value().request_close();
        if requested.is_ok() && !supervisor.read_value().pending_close() {
            changed_document(None);
            invoker.set_value(None);
            restore_focus();
        }
        sync();
    });
    let on_back_to_launcher = move |ev: ev::MouseEvent| {
        ev.prevent_default();
        if !enabled(CommandId::BackToLauncher) {
            return;
        }
        remember_button(&ev);
        close_to_launcher();
    };
    let on_restart_recovery = keep(move || {
        if !enabled(CommandId::RestartSession) {
            return;
        }
        let recovered = {
            let mut sup = supervisor.write_value();
            sup.manual_restart()
                .is_ok_and(|generation| sup.mark_session_recovered(generation))
        };
        sync();
        if recovered {
            restore_focus();
        }
    });
    let save_recovery = keep(move || {
        if !enabled(CommandId::SaveRecoveryCopy) {
            return;
        }
        if let Ok(bundle) = supervisor.read_value().prepare_recovery_copy() {
            if downloads
                .offer(&bundle, "maktab-recovery.bin", "application/octet-stream")
                .is_err()
            {
                say(|s| &s.save_failed);
            } else {
                say_as(text_now(strings, |s| &s.recovery_open), false);
            }
        }
    });

    let toggle_theme = move || {
        let next = theme.get_untracked().toggle();
        theme.set(next);
        store_theme(next);
    };
    let open_palette = keep(move || {
        // Also while a file is read or saved: another one can be chosen then.
        let ctx = supervisor
            .read_value()
            .command_context(is_composing.get_untracked());
        if !is_command_enabled(CommandId::OpenCommandPalette, ctx) {
            return;
        }
        switcher_open.set(false);
        palette_query.set(String::new());
        palette_index.set(0);
        palette_open.set(true);
    });
    // Closing returns focus to the command field so actions remember a live invoker.
    let close_palette = move || {
        palette_open.set(false);
        if let Some(field) = command_field_ref.get_untracked() {
            let _ = field.focus();
        }
    };
    let palette_items = Memo::new(move |_| {
        // Track everything that changes which commands are enabled.
        phase.track();
        filename.track();
        has_dirty_prompt.track();
        busy.track();
        queued.track();
        palette_open.track();
        can_resume.track();
        save_plan.track();
        let s = strings.get();
        let query = palette_query.get();
        let mut items = Vec::new();
        let mut push = |action: PaletteAction, label: String| {
            let cmd = match action {
                PaletteAction::Command(CommandId::OpenFile) => None,
                PaletteAction::Command(cmd) => Some(cmd),
                PaletteAction::NextQueuedFile => Some(CommandId::OpenFile),
                PaletteAction::RetryDownload => None,
            };
            if cmd.is_some_and(|cmd| !enabled(cmd)) || !palette_matches(&label, &query) {
                return;
            }
            let shortcut = match action {
                PaletteAction::Command(cmd) => shortcut_label(cmd),
                _ => None,
            };
            items.push(PaletteItem {
                action,
                label,
                shortcut,
            });
        };
        push(
            PaletteAction::Command(CommandId::OpenFile),
            s.open_file.clone(),
        );
        push(
            PaletteAction::Command(CommandId::SaveCopy),
            s.save_copy.clone(),
        );
        push(
            PaletteAction::Command(CommandId::KeepEditing),
            s.keep_editing.clone(),
        );
        if !queued.get().is_empty() {
            push(PaletteAction::NextQueuedFile, s.next_file.clone());
        }
        if downloads.available.get() {
            push(PaletteAction::RetryDownload, s.retry_download.clone());
        }
        if filename.get().is_some() {
            push(
                PaletteAction::Command(CommandId::BackToLauncher),
                s.back_to_launcher.clone(),
            );
        }
        for (engine, name, kind) in [
            (WebEngine::Wathaeq, &s.app_wathaeq, &s.type_wathaeq),
            (WebEngine::Nosos, &s.app_nosos, &s.type_nosos),
            (WebEngine::Jadawel, &s.app_jadawel, &s.type_jadawel),
            (WebEngine::Shara2e7, &s.app_shara2e7, &s.type_shara2e7),
            (WebEngine::Rosoom, &s.app_rosoom, &s.type_rosoom),
        ] {
            push(
                PaletteAction::Command(CommandId::LaunchEngine(engine)),
                format!("{name} · {kind}"),
            );
        }
        push(
            PaletteAction::Command(CommandId::RestartSession),
            s.recovery_restart.clone(),
        );
        push(
            PaletteAction::Command(CommandId::SaveRecoveryCopy),
            s.recovery_save.clone(),
        );
        push(
            PaletteAction::Command(CommandId::SwitchLanguage),
            s.switch_lang.clone(),
        );
        let theme_label = if theme.get() == Theme::Dark {
            s.theme_to_light.clone()
        } else {
            s.theme_to_dark.clone()
        };
        push(PaletteAction::Command(CommandId::ToggleTheme), theme_label);
        items
    });
    let run_palette_action = keep(move |action: PaletteAction| {
        close_palette();
        match action {
            PaletteAction::Command(CommandId::OpenFile) => trigger_open_picker(),
            PaletteAction::Command(CommandId::SaveCopy) => trigger_save_copy(),
            PaletteAction::Command(CommandId::KeepEditing) => keep_editing_action(),
            PaletteAction::Command(CommandId::SwitchLanguage) => {
                toggle_locale_action(locale.get_untracked().toggle())
            }
            PaletteAction::Command(CommandId::ToggleTheme) => toggle_theme(),
            PaletteAction::Command(CommandId::BackToLauncher) => {
                if enabled(CommandId::BackToLauncher) {
                    remember_focus();
                    close_to_launcher();
                }
            }
            PaletteAction::Command(CommandId::LaunchEngine(engine)) => launch_engine_action(engine),
            PaletteAction::Command(CommandId::RestartSession) => on_restart_recovery(),
            PaletteAction::Command(CommandId::SaveRecoveryCopy) => save_recovery(),
            PaletteAction::Command(CommandId::OpenCommandPalette) => {}
            PaletteAction::NextQueuedFile => {
                remember_focus();
                activate(0);
            }
            PaletteAction::RetryDownload => {
                let _ = downloads.click();
            }
        }
    });
    let on_palette_keydown = move |ev: ev::KeyboardEvent| {
        if ev.is_composing() {
            return;
        }
        let count = palette_items.with_untracked(Vec::len);
        match ev.key().as_str() {
            "Escape" => {
                ev.prevent_default();
                close_palette();
            }
            "ArrowDown" if count > 0 => {
                ev.prevent_default();
                palette_index.update(|i| *i = (*i + 1) % count);
            }
            "ArrowUp" if count > 0 => {
                ev.prevent_default();
                palette_index.update(|i| *i = (*i + count - 1) % count);
            }
            "Enter" => {
                ev.prevent_default();
                let chosen = palette_items.with_untracked(|items| {
                    items
                        .get(palette_index.get_untracked().min(count.saturating_sub(1)))
                        .map(|item| item.action)
                });
                if let Some(action) = chosen {
                    run_palette_action(action);
                }
            }
            "Tab" => {
                // Keep keyboard focus inside the modal palette.
                ev.prevent_default();
            }
            _ => {}
        }
    };
    // Close the suite switcher when the pointer goes down anywhere outside it.
    {
        let handle = window_event_listener(ev::pointerdown, move |ev: ev::PointerEvent| {
            if !switcher_open.get_untracked() {
                return;
            }
            let inside = ev
                .target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                .and_then(|el| el.closest(".tb-switcher").ok().flatten())
                .is_some();
            if !inside {
                switcher_open.set(false);
            }
        });
        let move_handle = window_event_listener(ev::pointermove, move |ev| {
            if pinch_move(&ev) {
                return;
            }
            scene_surface.drag(&ev);
        });
        let up_handle = window_event_listener(ev::pointerup, move |ev| {
            pinch_up(ev.pointer_id());
            if let Some(op) = scene_surface.release(&ev) {
                edit_scene.with_value(|edit| edit(op));
            }
        });
        let cancel_handle = window_event_listener(ev::pointercancel, move |ev| {
            pinch_up(ev.pointer_id());
            scene_surface.cancel(Some(ev.pointer_id()));
        });
        // Escape puts a shape back wherever the focus is.
        let escape_handle = window_event_listener(ev::keydown, move |ev| {
            if ev.key() == "Escape" && scene_surface.cancel(None) {
                ev.prevent_default();
            }
        });
        on_cleanup(move || {
            handle.remove();
            move_handle.remove();
            up_handle.remove();
            cancel_handle.remove();
            escape_handle.remove();
        });
    }
    let on_switcher_keydown = move |ev: ev::KeyboardEvent| {
        if ev.key() == "Escape" && switcher_open.get_untracked() {
            ev.prevent_default();
            switcher_open.set(false);
            if let Some(button) = switcher_button_ref.get_untracked() {
                let _ = button.focus();
            }
        }
    };

    // The panel beside the document. Each app has one of its own.
    let studio_engine = Memo::new(move |_| {
        if is_sheet_document.get() {
            Some(WebEngine::Jadawel)
        } else if is_pdf_document.get() {
            Some(WebEngine::Wathaeq)
        } else if is_rosoom_document.get() {
            rosoom_state
                .with(RosoomEditorState::can_edit)
                .then_some(WebEngine::Rosoom)
        } else if is_shara2e7_document.get() {
            let presents = shara2e7_state.with(|d| d.presenter.is_presenting());
            (!presents).then_some(WebEngine::Shara2e7)
        } else {
            let view = engine_view.get();
            (view.rich && !view.opening).then_some(WebEngine::Nosos)
        }
    });
    let studio_place = StoredValue::new_local(Box::new(move || {
        let mut place = Place {
            arabic: locale.get() == Locale::Ar,
            today: local_civil_date(),
            ..Place::default()
        };
        match studio_engine.get() {
            Some(WebEngine::Jadawel) => sheet_grid.with(|grid| {
                let (start_row, start_col, end_row, end_col) = grid.selection_bounds();
                place.cells = GridArea {
                    sheet: grid.active_sheet,
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                };
            }),
            Some(WebEngine::Wathaeq) => {
                pdf_viewer.with(|viewer| {
                    place.slot = viewer.active_slot;
                    place.turned = viewer.active_effective_rotation();
                    place.can_edit = viewer.can_organize();
                    // Of a very long document only some pages are known here.
                    if viewer.pages().len() == viewer.total_pages() as usize {
                        place.slots = viewer.pages().iter().map(|page| page.slot).collect();
                    }
                });
                place.found = pdf_search.with(|search| {
                    let found = search.results.matches.iter();
                    found
                        .flat_map(|found| found.rects.iter().map(|rect| (found.slot, *rect)))
                        .collect()
                });
            }
            Some(WebEngine::Rosoom) => place.page = rosoom_state.with(|st| st.active_page),
            Some(WebEngine::Shara2e7) => shara2e7_state.with(|deck| {
                place.slide = deck.active_slide;
                let summary = deck.summary.as_ref();
                place.can_edit = summary.is_some_and(|summary| summary.editing);
                place.slides = summary.map_or_else(Vec::new, |summary| {
                    summary.slides.iter().map(|slide| slide.id).collect()
                });
            }),
            _ => {}
        }
        place
    }) as Box<dyn Fn() -> Place>);
    let studio_place_now = move || untrack(|| studio_place.with_value(|place| place()));
    let press_id = move |id: &str| {
        if let Some(input) = input_by_id(id) {
            input.click();
        }
    };
    let run_studio = keep(move |effects: Vec<StudioEffect>| {
        let host = engine_host.get_value();
        let mut effects = VecDeque::from(effects);
        while let Some(effect) = effects.pop_front() {
            match effect {
                StudioEffect::Ask(ask) => {
                    let topic = StudioTopic::of(&ask);
                    if let Err(code) = host.studio_ask(ask, None) {
                        let next = studio.try_update(|state| state.failed(topic, code));
                        effects.extend(next.unwrap_or_default());
                    }
                }
                StudioEffect::List(tabs, list) => {
                    let len = list.len() as u32;
                    let ask = StudioAsk::Recipients { tabs, len };
                    if let Err(code) = host.studio_ask(ask, Some(list)) {
                        // The panel goes back to the list the worker has.
                        let topic = StudioTopic::Recipients;
                        let next = studio.try_update(|state| state.failed(topic, code));
                        effects.extend(next.unwrap_or_default());
                    }
                }
                StudioEffect::Edit(edits) => {
                    // What is being typed on a slide or diagram goes first.
                    if !save_scene_text() {
                        return studio.update(StudioState::unchanged);
                    }
                    if let Err(code) = host.studio_edit(edits) {
                        // A save after it would be without the change.
                        return studio.update(|state| state.refused(code));
                    }
                    if is_pdf_document.get_untracked() {
                        // A save waits until the change is in the document.
                        pdf_edit_pending.set(true);
                    }
                }
                StudioEffect::Insert(text) => rich.insert(&text),
                StudioEffect::PickList => press_id("studioListFile"),
                StudioEffect::PickPdf => press_id("studioPdfFile"),
                StudioEffect::EditSlides => {
                    apply_scene_op.with_value(|f| f(SceneOp::BeginDeckEdit));
                }
                StudioEffect::SaveVisio => export_scene.with_value(|f| f(LocalFormat::Vsdx)),
                StudioEffect::Save => trigger_save_copy(),
            }
        }
    });
    let act_in_studio = StoredValue::new_local(Box::new(move |act: Act, value: String| {
        let place = studio_place_now();
        let effects = studio.try_update(|state| state.act(act, &value, &place));
        run_studio(effects.unwrap_or_default());
    }) as Box<dyn Fn(Act, String)>);
    let close_studio = StoredValue::new_local(Box::new(move || {
        studio.update(StudioState::close);
        focus_by_id("btnStudio");
    }) as Box<dyn Fn()>);
    let toggle_studio = move || {
        if studio.with_untracked(StudioState::is_open) {
            return close_studio.with_value(|close| close());
        }
        if let Some(engine) = studio_engine.get_untracked() {
            let place = studio_place_now();
            let effects = studio.try_update(|state| state.show(engine, &place));
            run_studio(effects.unwrap_or_default());
        }
    };
    engine_host.get_value().set_studio_listener(move |event| {
        let effects = match event {
            StudioHostEvent::View { topic, view, .. } => {
                let place = studio_place_now();
                studio.try_update(|state| state.answered(topic, *view, &place))
            }
            StudioHostEvent::Failed { topic, code } => {
                studio.try_update(|state| state.failed(topic, code))
            }
            StudioHostEvent::Refused(code) => {
                studio.update(|state| state.refused(code));
                if is_pdf_document.get_untracked() {
                    pdf_edit_pending.set(false);
                    if save_waits.get_untracked() {
                        // The file would be without the change the save was to come after.
                        save_waits.set(false);
                        say(|s| &s.save_failed);
                    }
                }
                None
            }
            StudioHostEvent::Unchanged => {
                studio.update(StudioState::unchanged);
                if is_pdf_document.get_untracked() {
                    pdf_edit_pending.set(false);
                }
                None
            }
            StudioHostEvent::Letters(bytes) => {
                let format = LocalFormat::Docx;
                let own = supervisor
                    .read_value()
                    .active_source()
                    .map_or_else(String::new, |source| source.display_name.clone());
                let (stem, _) = split_filename(&own);
                let letters = text_now(strings, |s| &s.studio_letters);
                let name = sanitize_download_name(&format!("{stem} - {letters}.docx"), format);
                if downloads.offer(&bytes, &name, format.mime_type()).is_ok() {
                    studio.update(StudioState::letters_done);
                    say(|s| &s.toast_download_offered);
                } else {
                    studio.update(|state| {
                        state.failed(StudioTopic::Letters, WebErrorCode::Conflict);
                    });
                    say(|s| &s.save_failed);
                }
                None
            }
        };
        run_studio(effects.unwrap_or_default());
    });
    // The panel follows the document: every change, another page, and the start of editing.
    Effect::new(move |was: Option<Option<(u32, u32, u32, bool)>>| {
        if !studio.with(StudioState::is_open) {
            return None;
        }
        let view = engine_view.get();
        let (page, can_edit) = studio_place.with_value(|place| {
            let place = place();
            (place.page, place.can_edit)
        });
        let old = was.flatten();
        if view.status != EngineStatus::Ready || view.busy {
            return old;
        }
        let now = Some((view.generation, view.rev, page, can_edit));
        if old.is_some() && old != now {
            untrack(|| {
                let place = studio_place_now();
                let effects = studio.try_update(|state| state.changed(&place));
                run_studio(effects.unwrap_or_default());
            });
        }
        now
    });
    let studio_problem =
        Memo::new(move |_| strings.with(|t| studio.with(|state| state.problem(t))));
    Effect::new(move |_| {
        if let Some(problem) = studio_problem.get() {
            announce_error(problem);
        }
    });
    // A file for the panel: a list of recipients, or a PDF whose pages are added.
    let on_studio_file = move |ev: ev::Event, is_list: bool| {
        let input = ev.target().and_then(|target| {
            let input = target.dyn_into::<web_sys::HtmlInputElement>();
            input.ok()
        });
        let Some(input) = input else {
            return;
        };
        let file = input.files().and_then(|files| files.get(0));
        input.set_value("");
        let Some(file) = file else {
            return;
        };
        let of = engine_session.get_value();
        spawn_local(async move {
            // Far more than either can be is not read at all.
            const MOST: f64 = 16.0 * 1024.0 * 1024.0;
            let bytes = if file.size() > MOST {
                vec![0; MOST as usize / 2]
            } else {
                let read = wasm_bindgen_futures::JsFuture::from(file.array_buffer());
                match read.await {
                    Ok(buffer) => Uint8Array::new(&buffer).to_vec(),
                    Err(_) => Vec::new(),
                }
            };
            if engine_session.get_value() != of {
                return;
            }
            let effects = studio.try_update(|state| {
                if is_list {
                    state.take_list(&file.name(), bytes)
                } else {
                    state.take_pdf(&bytes)
                }
            });
            run_studio(effects.unwrap_or_default());
        });
    };

    let studio_name = move || {
        let engine = studio_engine.get();
        engine.map_or_else(String::new, |engine| {
            strings.with(|t| studio::title(engine, t).clone())
        })
    };
    let is_editor_open = move || filename.get().is_some();
    let current_app = move || match route.get() {
        Route::Local(WebEngine::Jadawel) => SuiteApp::Jadawel,
        Route::Local(WebEngine::Wathaeq) => SuiteApp::Wathaeq,
        Route::Local(WebEngine::Shara2e7) => SuiteApp::Shara2e7,
        Route::Local(WebEngine::Rosoom) => SuiteApp::Rosoom,
        Route::Local(WebEngine::Nosos) => SuiteApp::Nosos,
        _ => SuiteApp::Maktab,
    };
    let ar = move || locale.get() == Locale::Ar;
    let dark_paper = RwSignal::new(false);
    let paper_tone = RwSignal::new(String::from("graphite"));
    let paper_available =
        move || theme.get() == Theme::Dark && (engine_view.get().rich || is_pdf_document.get());

    // Global keyboard shortcut listener respecting IME `isComposing`.
    {
        let handle = window_event_listener(ev::keydown, move |ev: ev::KeyboardEvent| {
            let composing = ev.is_composing()
                || is_composing.get_untracked()
                || pdf_search.with_untracked(|s| s.is_composing);
            // Saving comes first: also from the palette and during a slide show. Whenever a
            // document is open the browser does not save the page itself. A document that
            // cannot be saved now waits, or says why.
            let palette = palette_open.get_untracked();
            if untrack(word_pending)
                && !palette
                && !composing
                && !ev.ctrl_key()
                && !ev.meta_key()
                && !ev.alt_key()
                && ev.key().chars().count() == 1
                && document().active_element().is_none_or(|el| {
                    el.tag_name() == "BODY"
                        || greeting
                            .with_value(|g| g.as_ref().and_then(|(e, _)| e.as_ref()) == Some(&el))
                })
            {
                ev.prevent_default();
                rich.pending_key(&ev.key());
                return;
            }
            if (ev.ctrl_key() || ev.meta_key())
                && !ev.alt_key()
                && shortcut_key(&ev.key(), &ev.code()).eq_ignore_ascii_case("s")
            {
                let ctx = supervisor.read_value().command_context(composing);
                if ctx.has_document || palette {
                    ev.prevent_default();
                }
                // A key held down is one save, not one for every repeat.
                if !ctx.has_document || ev.repeat() {
                    return;
                }
                // Text that could not be recorded counts as composed too, see `commit_text`.
                let word = ev.is_composing()
                    || reconciler.read_value().is_composing()
                    || rich.composing.get_untracked()
                    || pdf_search.with_untracked(|s| s.is_composing);
                if let Some(block) =
                    save_block(ctx, word, busy.get_untracked(), save_waits.get_untracked())
                {
                    return say_blocked(block);
                }
                if palette {
                    close_palette();
                }
                return trigger_save_copy();
            }
            // The open palette and active presentation own the keyboard (including digit+Enter jump).
            if palette || shara2e7_state.with_untracked(|d| d.presenter.is_presenting()) {
                return;
            }
            if !composing
                && (ev.ctrl_key() || ev.meta_key())
                && ev.shift_key()
                && !ev.alt_key()
                && ev.code() == "Digit9"
                && untrack(paper_available)
            {
                ev.prevent_default();
                dark_paper.update(|dark| *dark = !*dark);
                return;
            }
            let key_str = ev.key();
            let code = ev.code();
            let pressed = KeyEventInput {
                key: &key_str,
                ctrl: ev.ctrl_key(),
                meta: ev.meta_key(),
                alt: ev.alt_key(),
                shift: ev.shift_key(),
                is_composing: composing,
                in_editor: false,
            };
            if let Some(key) = step_key(pressed, &code) {
                // The page of a slide, a diagram and a PDF has no undo of its own.
                let repeats = ev.repeat();
                if supervisor.read_value().command_context(false).modal_open {
                    return;
                }
                if is_rosoom_document.get_untracked() {
                    let can_edit = rosoom_state.with_untracked(RosoomEditorState::can_edit);
                    step_keys::press(&ev, step_keys::DIAGRAM, key, can_edit, |on| {
                        step_keys::asks(rosoom_state, key, on, repeats)
                    });
                } else if is_shara2e7_document.get_untracked() {
                    let can_edit =
                        shara2e7_state.with_untracked(Shara2e7EditorState::is_editing_mode);
                    step_keys::press(&ev, step_keys::DECK, key, can_edit, |on| {
                        step_keys::asks(shara2e7_state, key, on, repeats)
                    });
                } else {
                    // Any other editor has no such buttons, and keys of its own.
                    let can_edit = pdf_viewer.with_untracked(WathaeqViewerState::can_organize);
                    step_keys::press(&ev, step_keys::PDF, key, can_edit, |on| {
                        let waits = pdf_edit_pending.get_untracked();
                        let now = pdf_viewer
                            .try_update_untracked(|v| v.steps.asks(key, on, waits, repeats));
                        now == Some(true)
                    });
                }
                return;
            }
            let in_editor = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.active_element())
                .is_some_and(|el| {
                    // Any field that takes text. With a document open no plain key starts
                    // an app at all: see `dispatch_keyboard_shortcut`.
                    el.id() == semantics::OVERLAY_ID
                        || el.id() == "pdfOrganizer"
                        || el
                            .closest(
                                "input, textarea, select, \
                                 [contenteditable]:not([contenteditable='false'])",
                            )
                            .ok()
                            .flatten()
                            .is_some()
                        || ((is_rosoom_document.get_untracked()
                            || is_shara2e7_document.get_untracked())
                            && el
                                .closest("#rosoomEditor, #shara2e7Editor, #pdfViewport")
                                .ok()
                                .flatten()
                                .is_some())
                });
            let ctx = supervisor.read_value().command_context(composing);
            // A shortcut letter is the same under an Arabic layout.
            let key = if ev.ctrl_key() || ev.meta_key() {
                shortcut_key(&key_str, &code)
            } else {
                key_str.as_str()
            };
            let input = KeyEventInput {
                key,
                in_editor,
                ..pressed
            };
            // A file can be chosen at any time.
            let any_time = CommandContext {
                is_saving: false,
                modal_open: false,
                ..ctx
            };
            let cmd = dispatch_keyboard_shortcut(input, ctx).or_else(|| {
                dispatch_keyboard_shortcut(input, any_time)
                    .filter(|cmd| *cmd == CommandId::OpenFile)
            });
            if let Some(cmd) = cmd {
                ev.prevent_default();
                match cmd {
                    CommandId::OpenFile => trigger_open_picker(),
                    CommandId::KeepEditing => keep_editing_action(),
                    CommandId::SwitchLanguage => {
                        toggle_locale_action(locale.get_untracked().toggle())
                    }
                    CommandId::LaunchEngine(engine) => launch_engine_action(engine),
                    CommandId::OpenCommandPalette => open_palette(),
                    // Handled above, before anything else owns the keyboard.
                    CommandId::SaveCopy
                    | CommandId::ToggleTheme
                    | CommandId::BackToLauncher
                    | CommandId::RestartSession
                    | CommandId::SaveRecoveryCopy => {}
                }
            }
        });
        on_cleanup(move || handle.remove());
    }

    let app_grid_launch = StoredValue::new_local(Box::new(move |engine: WebEngine| {
        launch_engine_action(engine);
    }) as Box<dyn Fn(WebEngine)>);

    let word_meta_text = move || {
        let loc = locale.get();
        if !editable.get() {
            return filename
                .get()
                .and_then(|file| {
                    file.rsplit_once('.')
                        .map(|(_, ext)| ext.to_ascii_uppercase())
                })
                .unwrap_or_default();
        }
        let words = count_words(&editor_text.get());
        let label = text_live(strings, |s| &s.words_label);
        format!("{} {label}", format_localized_count(loc, words))
    };

    let save_description = move || {
        let label = text_live(strings, |s| &s.save_copy);
        match save_reason() {
            Some(reason) => format!("{label} · {reason}"),
            None => label,
        }
    };
    // Entries that wait for the worker or for the user are in no draft of the file yet.
    let sheet_unfinished = Memo::new(move |_| {
        is_sheet_document.get()
            && sheet_grid.with(|g| sheet_formula.with(|f| g.has_unfinished_input(f)))
    });
    // Nor is text of a document that is not in it yet.
    let rich_waits =
        Memo::new(move |_| rich.loose.get() || engine_view.with(|view| view.rich && view.drafts));
    let would_lose = Memo::new(move |_| {
        is_dirty.get()
            || sheet_unfinished.get()
            || rich_waits.get()
            // A word that is only in the box beside a plain text.
            || ime_draft.with(Option::is_some)
    });
    // Register only while a local draft would be lost on navigation.
    Effect::new(move |_| {
        if would_lose.get() {
            let handle = window_event_listener(ev::beforeunload, move |ev| {
                if would_lose.get_untracked() {
                    ev.prevent_default();
                }
            });
            on_cleanup(move || handle.remove());
        }
    });
    let mode_label = move || {
        if let Some(reason) = save_reason() {
            reason
        } else if is_dirty.get() {
            text_live(strings, |s| &s.status_dirty)
        } else if !can_resume.get() {
            text_live(strings, |s| &s.read_only)
        } else {
            text_live(strings, |s| &s.local_only)
        }
    };
    let question_text = keep(move || {
        if closing.get() {
            return text_live(strings, |s| &s.close_prompt);
        }
        let next = isolate_bidi_text(&next_name.get());
        text_live(strings, |s| &s.dirty_prompt_body).replace("{file}", &next)
    });
    let slow_text = keep(move || {
        let name = isolate_bidi_text(&slow_read.get().unwrap_or_default());
        text_live(strings, |s| &s.open_slow).replace("{file}", &name)
    });
    Effect::new(move |_| {
        if slow_read.with(Option::is_some) {
            let said = untrack(slow_text);
            say_as(said, false);
        }
    });
    let on_stop_read = move |_: ev::MouseEvent| {
        reading.cancel();
        restore_focus();
    };
    let queued_activate_cb = StoredValue::new_local(Box::new(move |ev: ev::MouseEvent, index| {
        remember_button(&ev);
        activate(index);
    }) as Box<dyn Fn(ev::MouseEvent, usize)>);
    let theme_label = move || {
        if theme.get() == Theme::Dark {
            text_live(strings, |s| &s.theme_to_light)
        } else {
            text_live(strings, |s| &s.theme_to_dark)
        }
    };

    // What the area with the page is, for a screen reader. It gets the focus in these editors.
    let page_area = move || {
        let which: fn(&LocaleStrings) -> &String = if is_rosoom_document.get() {
            |s| &s.page_area_diagram
        } else if is_shara2e7_document.get() {
            |s| &s.page_area_slide
        } else if is_pdf_document.get() {
            |s| &s.page_area_pdf
        } else {
            return None;
        };
        Some(text_live(strings, which))
    };
    let wathaeq_view_actions = WathaeqViewActions {
        handle_page_nav: StoredValue::new_local(Box::new(handle_page_nav)),
        render_pdf_tiles: StoredValue::new_local(Box::new(render_pdf_tiles)),
        run_pdf_search: StoredValue::new_local(Box::new(run_pdf_search)),
        apply_pdf_edit: StoredValue::new_local(Box::new(apply_pdf_edit)),
        edit_pending: pdf_edit_pending,
        unlock_pdf: StoredValue::new_local(Box::new(move |input: UnlockInput| {
            let _ = engine_host.get_value().pdf_unlock(input);
        })),
        scrub_pdf_unlock_value: StoredValue::new_local(Box::new(scrub_pdf_unlock_value)),
    };

    let engine_mode_sig = Signal::derive(engine_mode);
    let engine_bar_actions = EngineBarActions {
        retry: StoredValue::new_local(Box::new(engine_retry)),
        recover: StoredValue::new_local(Box::new(engine_recover)),
        discard: StoredValue::new_local(Box::new(engine_discard)),
        checkpoint: StoredValue::new_local(Box::new(engine_checkpoint)),
    };
    let palette_close_cb = StoredValue::new_local(Box::new(close_palette) as Box<dyn Fn()>);
    let palette_run_cb =
        StoredValue::new_local(Box::new(run_palette_action) as Box<dyn Fn(PaletteAction)>);
    let palette_key_cb =
        StoredValue::new_local(Box::new(on_palette_keydown) as Box<dyn Fn(KeyboardEvent)>);

    Effect::new(move |_| {
        let Some(sec) = engine_panel_ref.get() else {
            return;
        };
        let el: web_sys::Element = sec.into();
        let v = engine_view.get();
        let _ = el.set_attribute("aria-label", &text_live(strings, |s| &s.engine_label));
        let _ = el.set_attribute("data-engine-status", v.status.as_str());
        let _ = el.set_attribute("data-engine-generation", &v.generation.to_string());
        let _ = el.set_attribute("data-engine-rev", &v.rev.to_string());
        let _ = el.set_attribute("data-engine-frames", &v.frames.to_string());
        let _ = el.set_attribute("data-engine-mode", v.mode.map_or("none", PixelMode::as_str));
        let _ = el.set_attribute(
            "data-engine-fonts",
            v.pack_source.map_or("none", PackSource::as_str),
        );
        let _ = el.set_attribute("data-engine-drafts", &v.drafts.to_string());
        let _ = el.set_attribute("data-engine-sync", &v.in_sync.to_string());
        let _ = el.set_attribute("data-word-pending", &word_pending().to_string());
        let _ = el.set_attribute("data-engine-rich", &(v.rich && !v.opening).to_string());
        let _ = el.set_attribute(
            "data-engine-use",
            engine_mode_sig.get().map_or("text", Mode::as_str),
        );
        let _ = el.set_attribute("data-engine-scroll", &v.scroll.to_string());
        let _ = el.set_attribute("data-engine-saved", &engine_saved.get().to_string());
    });

    // The name of the open file, or only its extension, which is never cut off.
    let shown_name = move |extension: bool| {
        let name = filename
            .get()
            .unwrap_or_else(|| text_live(strings, |s| &s.untitled_file));
        let (stem, end) = split_filename(&name);
        if extension { end } else { stem }.to_owned()
    };
    // One text of the catalog in the current language.
    let tr =
        move |pick: fn(&LocaleStrings) -> &String| live(move || strings.with(|s| pick(s).clone()));

    view! {
        <a class="skip-link" href="#main-workspace" tabindex="0">
            {tr(|s| &s.skip_to_main)}
        </a>

        <input
            type="file"
            id="fileInput"
            class="visually-hidden-input"
            node_ref=file_input_ref
            multiple=true
            accept=".txt,.md,.csv,.tsv,.svg,.drawio,.vsdx,.odg,.fodg,.pdf,.xfdf,.docx,.odt,.xlsx,.ods,.pptx,.odp,.mktb,.bin"
            on:change=on_file_input_change
        />

        <header class="titlebar" data-suite=live(move || current_app().slug()) role="banner" aria-label=tr(|s| &s.titlebar_label)>
            <div class="tb-start">
                <div class="tb-switcher" on:keydown=on_switcher_keydown>
                    <button
                        type="button"
                        class="tb-app-btn"
                        id="suiteSwitcher"
                        node_ref=switcher_button_ref
                        aria-haspopup="true"
                        aria-controls="suiteMenu"
                        aria-expanded=live(move || if switcher_open.get() { "true" } else { "false" })
                        aria-label=tr(|s| &s.suite_switcher_label)
                        aria-describedby="tip-suite"
                        data-tip="tip-suite"
                        on:click=move |_| switcher_open.update(|open| *open = !*open)
                    >
                        <span class="tb-app-icon" inner_html=live(move || current_app().icon_svg())></span>
                        <span class="svg-slot" aria-hidden="true" inner_html=SVG_CHEVRON></span>
                    </button>
                    {tip("tip-suite", tr(|s| &s.suite_switcher_label), None)}
                    <Show when=live(move || switcher_open.get())>
                        <SuiteMenuView switcher_open=switcher_open strings=strings />
                    </Show>
                </div>
                <a class="brand" href="/" on:click=on_back_to_launcher aria-describedby="tip-brand" data-tip="tip-brand">
                    <span class="wordmark">{live(move || current_app().name(&strings.get()))}</span>
                </a>
                {tip("tip-brand", tr(|s| &s.back_to_launcher), None)}
                <nav class="toolbar-row" role="toolbar" aria-label=tr(|s| &s.toolbar_label)>
                    <button type="button" class="btn btn-primary" id="btnOpenTop" on:click=move |_| trigger_open_picker()>
                        <span class="svg-slot" aria-hidden="true" inner_html=SVG_UPLOAD></span>
                        <span>{live(move || if is_editor_open() { if ar() { "ملف".to_string() } else { "File".to_string() } } else { strings.get().open_file.clone() })}</span>
                        <kbd class="kbd hide-sm">"Ctrl+O"</kbd>
                    </button>

                    <button
                        type="button"
                        class="icon-btn"
                        id="btnSaveTop"
                        disabled=live(move || !save_enabled())
                        aria-label=tr(|s| &s.save_copy)
                        aria-keyshortcuts="Control+S Meta+S"
                        aria-describedby="tip-save-top"
                        data-tip="tip-save-top"
                        inner_html=icons::SAVE
                        on:click=move |_| {
                            trigger_save_copy();
                            if engine_view.get_untracked().rich {
                                if !rich.waits_for_tap() {
                                    rich.focus();
                                }
                            } else if editable.get_untracked() {
                                if let Some(surface) = editor_ref.get_untracked() {
                                    let _ = surface.focus();
                                }
                            }
                        }
                    ></button>
                    {tip("tip-save-top", save_description, shortcut_label(CommandId::SaveCopy))}
                    <Show when=live(move || is_pdf_document.get())>
                        <button type="button" class="btn"
                            disabled=live(move || pdf_edit_pending.get() || !pdf_viewer.with(|v| v.can_export_copy()))
                            on:click=move |_| {
                                if engine_host.get_value().export(LocalFormat::Xfdf).is_err() {
                                    say(|s| &s.save_failed);
                                }
                            }>{live(move || if ar() {"تنزيل التعليقات بصيغة XFDF"} else {"Download XFDF notes"})}</button>
                    </Show>

                    <button
                        type="button"
                        class="icon-btn"
                        id="btnKeepTop"
                        hidden=live(move || !can_resume.get())
                        aria-label=tr(|s| &s.keep_editing)
                        aria-keyshortcuts="Control+E Meta+E"
                        aria-describedby="tip-keep-top"
                        data-tip="tip-keep-top"
                        inner_html=icons::EDIT
                        on:click=move |_| keep_editing_action()
                    ></button>
                    {tip("tip-keep-top", tr(|s| &s.keep_editing), shortcut_label(CommandId::KeepEditing))}
                    <Show when=live(move || studio_engine.get().is_some())>
                        <button
                            type="button"
                            class="icon-btn"
                            id="btnStudio"
                            aria-label=live(studio_name)
                            aria-expanded=live(move || studio.with(StudioState::is_open).to_string())
                            aria-controls="studioPanel"
                            aria-describedby="tip-studio"
                            data-tip="tip-studio"
                            inner_html=live(move || studio_engine.get().map_or("", icon_of))
                            on:click=move |_| toggle_studio()
                        ></button>
                        {tip("tip-studio", studio_name, None)}
                    </Show>
                </nav>
                <span class="tb-divider" aria-hidden="true"></span>
                <span class="tb-doc-title" class:has-file=live(is_editor_open) id="tbDocTitle">
                    <span id="docFilename"><bdi><span>{live(move || shown_name(false))}</span><span>{live(move || shown_name(true))}</span></bdi></span>
                </span>
                <span
                    class="state-icon mode-chip"
                    class:dirty=live(move || is_dirty.get())
                    id="modeChip"
                    role="img"
                    aria-label=live(mode_label)
                    aria-describedby="tip-mode"
                    data-tip="tip-mode"
                    inner_html=live(move || if is_dirty.get() { icons::UNSAVED } else { icons::BROWSER })
                    data-unsaved=live(move || {
                        let scene = if is_rosoom_document.get() {
                            rosoom_state.with(RosoomEditorState::unsaved)
                        } else if is_shara2e7_document.get() {
                            shara2e7_state.with(Shara2e7EditorState::unsaved)
                        } else {
                            ""
                        };
                        if scene.is_empty() && is_dirty.get() { "document" } else { scene }
                    })
                ></span>
                {tip("tip-mode", mode_label, None)}
                <Show when=live(move || saved_on_device.get() && !is_dirty.get())>
                    <span
                        class="state-icon state-ok"
                        id="tbSaved"
                        role="img"
                        aria-label=tr(|s| &s.saved_on_device)
                        aria-describedby="tip-saved"
                        data-tip="tip-saved"
                        inner_html=icons::SAVED_DEVICE
                    ></span>
                    {tip("tip-saved", tr(|s| &s.saved_on_device), None)}
                </Show>
            </div>

            <div class="tb-center">
                <button
                    type="button"
                    class="tb-command-bar"
                    id="commandField"
                    node_ref=command_field_ref
                    aria-haspopup="dialog"
                    aria-keyshortcuts="Control+K Meta+K"
                    aria-expanded=live(move || if palette_open.get() { "true" } else { "false" })
                    on:click=move |_| open_palette()
                >
                    <span class="tb-command-left">
                        <span class="svg-slot" aria-hidden="true" inner_html=SVG_SEARCH></span>
                        <span class="tb-command-text">{tr(|s| &s.command_placeholder)}</span>
                    </span>
                    <kbd class="kbd-chip">"Ctrl+K"</kbd>
                </button>
            </div>

            <div class="tb-end">
                <Show when=live(is_editor_open)>
                    <button
                        type="button"
                        class="icon-btn"
                        id="btnCloseDoc"
                        aria-label=tr(|s| &s.back_to_launcher)
                        aria-describedby="tip-close-doc"
                        data-tip="tip-close-doc"
                        inner_html=icons::LAUNCHER
                        on:click=on_back_to_launcher
                    ></button>
                    {tip("tip-close-doc", tr(|s| &s.back_to_launcher), None)}
                </Show>
                <Show when=live(paper_available)>
                    <button type="button" id="paperToggle" class="paper-control"
                        aria-keyshortcuts="Control+Shift+9 Meta+Shift+9"
                        on:click=move |_| dark_paper.update(|v| *v = !*v)>
                        {live(move || match (ar(),dark_paper.get()) {
                            (true,true) => "صفحة بيضاء", (true,false) => "صفحة داكنة",
                            (false,true) => "White page", (false,false) => "Dark page",
                        })}
                    </button>
                    <select id="paperTone" class="paper-control"
                        aria-label=live(move || if ar() { "لون الصفحة" } else { "Page colour" })
                        prop:value=move || paper_tone.get()
                        on:change=move |ev| { paper_tone.set(event_target_value(&ev)); dark_paper.set(true); }>
                        <option value="graphite">{live(move || if ar() {"غرافيت"} else {"Graphite"})}</option>
                        <option value="slate">{live(move || if ar() {"أردوازي"} else {"Slate"})}</option>
                        <option value="warm">{live(move || if ar() {"فحمي دافئ"} else {"Warm charcoal"})}</option>
                    </select>
                </Show>
                <button
                    type="button"
                    class="icon-btn tb-icon-btn"
                    id="themeToggle"
                    aria-label=live(move || format!("{} · {}", if ar() { "المظهر" } else { "Appearance" }, theme_label()))
                    aria-describedby="tip-theme"
                    data-tip="tip-theme"
                    on:click=move |_| toggle_theme()
                ><span inner_html=icons::THEME></span><span class="tb-action-label">{live(move || if ar() { "المظهر" } else { "Appearance" })}</span></button>
                {tip("tip-theme", theme_label, None)}
                <button
                    type="button"
                    class="icon-btn tb-icon-btn"
                    id="langToggle"
                    data-lang=live(move || locale.get().toggle().as_str())
                    aria-label=live(move || format!("{} · {}", if ar() { "English" } else { "العربية" }, text_live(strings, |s| &s.switch_lang)))
                    aria-keyshortcuts="Control+L Meta+L"
                    aria-describedby="tip-lang"
                    data-tip="tip-lang"
                    on:click=move |_| toggle_locale_action(locale.get_untracked().toggle())
                ><span inner_html=icons::LANGUAGE></span><span class="tb-action-label" lang=live(move || locale.get().toggle().as_str())>{live(move || if ar() { "English" } else { "العربية" })}</span></button>
                {tip("tip-lang", tr(|s| &s.switch_lang), shortcut_label(CommandId::SwitchLanguage))}
            </div>
        </header>



        <Show when=live(move || palette_open.get())>
            <CommandPaletteView
                palette_query=palette_query
                palette_index=palette_index
                palette_items=palette_items
                strings=strings
                on_close=palette_close_cb
                on_run=palette_run_cb
                on_keydown=palette_key_cb
            />
        </Show>

        <main class="shell" data-editor=live(move || current_app().slug()) id="main-workspace" tabindex="-1" aria-label=tr(|s| &s.workspace_label)>
            <section class="main-col" aria-label=tr(|s| &s.workspace_label)>
                <div class="workspace-window">
                    <Show when=live(move || downloads.available.get())>
                        <a
                            id="retryDownload"
                            href="#"
                            class="icon-btn"
                            role="button"
                            aria-label=tr(|s| &s.retry_download)
                            aria-describedby="tip-retry"
                            data-tip="tip-retry"
                            inner_html=icons::RETRY_DOWNLOAD
                            on:click=move |ev: ev::MouseEvent| {
                                ev.prevent_default();
                                let _ = downloads.click();
                            }
                        ></a>
                        {tip("tip-retry", tr(|s| &s.retry_download), None)}
                    </Show>
                    // Always there: a screen reader tells only what changes in it.
                    <div class="visually-hidden" id="queueLive" role="status" aria-live="polite">
                        {live(move || {
                            let names = queued.get();
                            if names.is_empty() {
                                return String::new();
                            }
                            let label = text_live(strings, |s| &s.queued_files);
                            let count = format_localized_count(locale.get(), names.len());
                            format!("{label} ({count}): {}", name_files(&names))
                        })}
                    </div>
                    <Show when=live(move || slow_read.get().is_some())>
                        <div class="recovery-banner" id="slowRead">
                            <span class="recovery-title">{live(slow_text)}</span>
                            <button type="button" class="btn btn-ghost" id="btnStopRead" on:click=on_stop_read>
                                {tr(|s| &s.open_stop)}
                            </button>
                        </div>
                    </Show>
                    <Show when=live(move || !queued.get().is_empty())>
                        <QueuedFilesView
                            queued=queued
                            locale=locale
                            strings=strings
                            on_activate=queued_activate_cb
                        />
                    </Show>

                    <Show when=live(move || phase.get() == Phase::Recovering)>
                        <div class="recovery-banner" role="alert">
                            <div class="recovery-copy">
                                <span class="recovery-title">{tr(|s| &s.recovery_title)}</span>
                                <span class="recovery-hint">{live(move || if restart_failed.get() { text_live(strings, |s| &s.restart_failed) } else { text_live(strings, |s| &s.recovery_hint) })}</span>
                            </div>
                            <div class="toolbar-right">
                                <button type="button" class="btn btn-primary" node_ref=restart_ref disabled=live(move || busy.get() || has_dirty_prompt.get()) on:click=move |_| on_restart_recovery()>
                                    {tr(|s| &s.recovery_restart)}
                                </button>
                                <button
                                    type="button"
                                    class="icon-btn"
                                    id="btnRecoverySave"
                                    node_ref=recovery_save_ref
                                    disabled=live(move || busy.get() || has_dirty_prompt.get())
                                    aria-label=tr(|s| &s.recovery_save)
                                    aria-describedby="tip-recovery-save"
                                    data-tip="tip-recovery-save"
                                    inner_html=icons::DOWNLOAD
                                    on:click=move |_| save_recovery()
                                ></button>
                                {tip("tip-recovery-save", tr(|s| &s.recovery_save), None)}
                            </div>
                        </div>
                    </Show>

                    <Show when=live(move || has_dirty_prompt.get())>
                        <div class="confirm-dialog" role="alertdialog" aria-labelledby="dirtyTitle" aria-describedby="dirtyBody" aria-modal="false">
                            <div class="recovery-copy">
                                <span class="recovery-title" id="dirtyTitle">{tr(|s| &s.dirty_prompt_title)}</span>
                                <span class="recovery-hint" id="dirtyBody">{live(question_text)}</span>
                            </div>
                            <div class="toolbar-right">
                                <button
                                    type="button"
                                    class="icon-btn"
                                    id="btnStay"
                                    node_ref=cancel_ref
                                    aria-label=tr(|s| &s.dirty_prompt_cancel)
                                    aria-describedby="tip-stay"
                                    data-tip="tip-stay"
                                    inner_html=icons::CANCEL
                                    on:click=on_cancel_replace
                                ></button>
                                {tip("tip-stay", tr(|s| &s.dirty_prompt_cancel), None)}
                                <button type="button" class="btn btn-primary" on:click=on_confirm_replace>
                                    {live(move || if closing.get() { text_live(strings, |s| &s.discard_edits) } else { text_live(strings, |s| &s.dirty_prompt_discard) })}
                                </button>
                            </div>
                        </div>
                    </Show>

                    <div
                        class="dropzone"
                        class:dragover=live(move || is_dragover.get())
                        class:hidden=live(is_editor_open)
                        id="dropzone"
                        tabindex="0"
                        role="region"
                        aria-label=tr(|s| &s.dropzone_label)
                        on:dragenter=move |ev: ev::DragEvent| {
                            ev.prevent_default();
                            set_is_dragover.set(true);
                        }
                        on:dragover=move |ev: ev::DragEvent| {
                            ev.prevent_default();
                            set_is_dragover.set(true);
                        }
                        on:dragleave=move |ev: ev::DragEvent| {
                            ev.prevent_default();
                            set_is_dragover.set(false);
                        }
                        on:drop=on_drop
                    >
                        <div class="drop-icon-wrap" aria-hidden="true" inner_html=SVG_DROP_DOC></div>
                        <h1 class="drop-title" id="dropTitle">
                            <span>{tr(|s| &s.drop_lead)}</span>
                            " "
                            <span class="rose">{tr(|s| &s.drop_accent)}</span>
                        </h1>
                        <div class="drop-actions">
                            <button type="button" class="btn btn-primary" id="btnOpenMain" on:click=move |_| trigger_open_picker()>
                                <span class="svg-slot" aria-hidden="true" inner_html=SVG_UPLOAD></span>
                                <span>{tr(|s| &s.open_file)}</span>
                            </button>
                        </div>
                        <p class="drop-formats">".pdf · .xfdf · .docx · .odt · .md · .txt · .xlsx · .ods · .csv · .tsv · .pptx · .odp · .odg · .vsdx · .drawio · .svg · .mktb"</p>
                    </div>

                    // Keyed editor surface remains mounted across language toggles so active
                    // IME composition and draft edits are never lost.
                    <div class="editor-view" class:active=live(is_editor_open) id="editorView">
                        <Show when=live(move || !shara2e7_state.with(|d| d.presenter.is_presenting() && d.presenter.is_inline_fallback()))>
                        <textarea
                            class="editor-surface"
                            class:compact-scene-surface=live(move || is_rosoom_document.get() || is_shara2e7_document.get())
                            id="editorSurface"
                            node_ref=editor_ref
                            // A PDF or sheet has its own surface, and a document edited in place
                            // has the caret overlay.
                            hidden=live(move || {
                                is_pdf_document.get()
                                    || is_rosoom_document.get()
                                    || is_shara2e7_document.get()
                                    || is_sheet_document.get()
                                    || engine_view.get().rich
                            })
                            spellcheck="false"
                            aria-label=tr(|s| &s.editor_label)
                            readonly=live(move || !editable.get() || has_dirty_prompt.get())
                            placeholder=live(move || if editable.get() { text_live(strings, |s| &s.placeholder) } else if binary_draft.get() { text_live(strings, |s| &s.binary_draft) } else { text_live(strings, |s| &s.read_only) })
                            on:compositionstart=on_composition_start
                            on:compositionend=on_composition_end
                            on:input=on_editor_input
                            on:blur=on_editor_blur
                        />
                        </Show>
                        <Show when=live(move || is_rosoom_document.get())>
                            <RosoomEditorView
                                rosoom=rosoom_state
                                locale=locale
                                strings=strings
                                on_op=apply_scene_op
                                selection_waits=selection_waits
                                on_select=select_scene_target
                                on_toggle=toggle_scene_target
                                on_select_page=select_diagram_page
                                on_edit_text=edit_scene_text
                                on_export=export_scene
                                on_error=StoredValue::new_local(Box::new(announce_error) as Box<dyn Fn(String)>)
                            />
                        </Show>
                        <Show when=live(move || is_shara2e7_document.get() && !shara2e7_state.with(|d| d.presenter.is_presenting()))>
                            <Shara2e7EditorView
                                deck=shara2e7_state
                                locale=locale
                                strings=strings
                                on_op=apply_scene_op
                                on_previews=StoredValue::new_local(Box::new(move |ids| engine_host.get_value().sorter_previews(ids)) as Box<dyn Fn(Vec<u64>)>)
                                on_select_slide=select_shara2e7_slide
                                on_select_shape=select_slide_shape
                                on_edit_text=edit_scene_text
                                on_commit_text=commit_scene_text
                                on_save=StoredValue::new_local(Box::new(trigger_save_copy) as Box<dyn Fn()>)
                                can_save=Signal::derive(save_enabled)
                                on_start_present=start_presentation
                                on_error=StoredValue::new_local(Box::new(announce_error) as Box<dyn Fn(String)>)
                            />
                        </Show>
                        <Show when=live(move || is_shara2e7_document.get() && shara2e7_state.with(|d| d.presenter.is_presenting() && !d.presenter.is_inline_fallback()))>
                            <PresenterConsoleView
                                deck=shara2e7_state
                                locale=locale
                                strings=strings
                                elapsed_ms=present_elapsed_ms.read_only()
                                on_action=handle_presenter_action
                                on_resume_recovery=resume_presenter_recovery
                                on_request_fullscreen=request_audience_fullscreen
                            />
                        </Show>
                        <Show when=live(move || is_shara2e7_document.get() && shara2e7_state.with(|d| d.presenter.is_presenting() && d.presenter.is_inline_fallback()))>
                            <InlineAudienceView
                                deck=shara2e7_state
                                strings=strings
                                on_action=handle_presenter_action
                                on_resume_recovery=resume_presenter_recovery
                                on_request_fullscreen=request_audience_fullscreen
                            />
                        </Show>
                        <Show when=live(move || is_pdf_document.get())>
                            <WathaeqViewerView
                                pdf_viewer=pdf_viewer
                                pdf_search=pdf_search
                                pdf_semantics=pdf_semantics
                                pdf_page_input=pdf_page_input
                                pdf_page_live=pdf_page_live
                                pdf_unlock_value=pdf_unlock_value
                                locale=locale
                                strings=strings
                                actions=wathaeq_view_actions
                            />
                        </Show>
                        <Show when=live(move || is_sheet_document.get())>
                            <JadawelWorkspaceView
                                sheet_grid=sheet_grid
                                sheet_formula=sheet_formula
                                sheet_name_input=sheet_name_input
                                sheet_zoom_input=sheet_zoom_input
                                sheet_live=sheet_live
                                locale=locale
                                strings=strings
                                actions=sheet_view_actions
                            />
                        </Show>
                        // Pixels come from the engine worker. The canvas belongs to the
                        // shell, so a stopped worker never strands it.
                        // Unmounted during inline audience fallback so no private semantics DOM exists.
                        <Show when=live(move || !shara2e7_state.with(|d| d.presenter.is_presenting() && d.presenter.is_inline_fallback()))>
                        <section
                            class="engine-panel"
                            id="enginePanel"
                            data-paper=live(move || if paper_available() && dark_paper.get() {paper_tone.get()} else {"white".to_string()})
                            node_ref=engine_panel_ref
                            on:wheel=on_document_wheel
                        >
                            <div hidden=live(move || !engine_view.get().rich || word_pending())>
                                <RichToolbar editor=rich view=engine_view strings=strings />
                            </div>
                            <div
                                class="engine-canvas-stage engine-stage"
                                class:rich=live(move || engine_view.get().rich)
                                class:scene-canvas-stage=live(move || is_rosoom_document.get() || is_shara2e7_document.get())
                                class:slide-stage=live(move || is_shara2e7_document.get())
                                id="pdfViewport"
                                role=live(move || page_area().map(|_| "group"))
                                aria-label=live(page_area)
                                class:pdf-zoomed=live(move || is_pdf_document.get() && pdf_viewer.with(|v| (v.zoom - 1.0).abs() > f64::EPSILON))
                                dir="ltr"
                                tabindex=live(move || if is_pdf_document.get() || is_rosoom_document.get() || is_shara2e7_document.get() { "0" } else { "-1" })
                                on:dblclick=move |ev: ev::MouseEvent| {
                                    if !is_in_scene_text(&ev) {
                                        scene_surface.edit_at(&ev, save_scene_text);
                                    }
                                }
                                on:mousedown=move |ev: ev::MouseEvent| {
                                    if takes_press(&ev) {
                                        rich.pointer(&ev);
                                    }
                                }
                                on:pointerdown=move |ev: ev::PointerEvent| {
                                    if takes_press(&ev) {
                                        rich.touch(&ev);
                                    }
                                    if is_in_scene_text(&ev) {
                                        return;
                                    }
                                    if scene_surface.finger(&ev) {
                                        return;
                                    }
                                    scene_surface.press(&ev, save_scene_text);
                                }
                                on:keydown=move |ev: ev::KeyboardEvent| {
                                    let key = ev.key();
                                    // Bold, italic and underlined, as in PowerPoint, also while
                                    // typing. The browser has something else on these keys.
                                    let diagram = is_rosoom_document.get_untracked();
                                    if (diagram || is_shara2e7_document.get_untracked())
                                        && (ev.ctrl_key() || ev.meta_key())
                                        && !ev.alt_key() && !ev.shift_key()
                                        && is_letter_style(shortcut_key(&key, &ev.code()))
                                    {
                                        ev.prevent_default();
                                        let code = ev.code();
                                        let style = shortcut_key(&key, &code);
                                        let op = if ev.repeat() {
                                            None
                                        } else if diagram {
                                            rosoom_state.with_untracked(|st| st.style_letters(style))
                                        } else {
                                            shara2e7_state.with_untracked(|d| {
                                                d.style_letters(style).filter(|_| !d.presenter.is_presenting())
                                            })
                                        };
                                        if let Some(op) = op {
                                            apply_scene_op.with_value(|f| f(op));
                                        }
                                        return;
                                    }
                                    if ev.is_composing() || is_in_scene_text(&ev) {
                                        return;
                                    }
                                    let types = key.chars().count() == 1
                                        || matches!(key.as_str(), "Process" | "Dead");
                                    let moves = arrow_nudge_delta(&key, ev.shift_key()).is_some();
                                    if (types || moves)
                                        && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key()
                                        && selection_waits.with_value(|waits| waits())
                                    {
                                        // The page does not scroll away either. The space bar
                                        // still presses the button that has the focus.
                                        if key != " " {
                                            ev.prevent_default();
                                        }
                                        return;
                                    }
                                    if is_rosoom_document.get_untracked()
                                        && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key()
                                    {
                                        // To the ends and bends of the selected connector.
                                        if matches!(key.as_str(), "PageDown" | "PageUp")
                                            && focus_line_handle(key == "PageUp")
                                        {
                                            ev.prevent_default();
                                            return;
                                        }
                                        if moves {
                                            let op = rosoom_state.with_untracked(|st| {
                                                if !st.can_edit() {
                                                    return None;
                                                }
                                                let (dx, dy) = st.arrow_delta(&key, ev.shift_key())?;
                                                let Some(SceneTarget::Node { page: _, node }) = st.selected.filter(|_| st.can_move_selected()) else {
                                                    return st.nudge_line(dx, dy);
                                                };
                                                let page = st.active_page_summary()?;
                                                nudge_node(page, node, dx, dy).ok()
                                            });
                                            if let Some(op) = op {
                                                ev.prevent_default();
                                                let op = scene_surface.arrow(&ev, op);
                                                edit_scene.with_value(|edit| edit(op));
                                            }
                                            return;
                                        }
                                    }
                                    if is_shara2e7_document.get_untracked()
                                        && !shara2e7_state.with_untracked(|d| d.presenter.is_presenting())
                                        && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key()
                                    {
                                        if let Some((dx, dy)) = arrow_nudge_delta(&ev.key(), ev.shift_key()) {
                                            let op = shara2e7_state.with_untracked(|d| {
                                                if !d.can_edit_slide_text() {
                                                    return None;
                                                }
                                                let detail = d.active_slide_detail()?;
                                                let shape_id = d.selected_shape?;
                                                nudge_shape(detail, shape_id, dx, dy).ok()
                                            });
                                            if let Some(op) = op {
                                                ev.prevent_default();
                                                edit_scene.with_value(|edit| edit(op));
                                            }
                                            return;
                                        }
                                    }
                                    // Typing with a shape selected replaces its text, as in
                                    // PowerPoint. The key itself, or the word an input method
                                    // starts with it, goes to the text that now has the focus.
                                    if key == "F2" && scene_surface.edit_text(false) {
                                        ev.prevent_default();
                                        return;
                                    }
                                    if types
                                        && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key()
                                        && scene_surface.edit_text(true)
                                    {
                                        return;
                                    }
                                    if !is_pdf_document.get_untracked() {
                                        return;
                                    }
                                    let delta = match key.as_str() {
                                        "ArrowRight" => Some((256, 0)),
                                        "ArrowLeft" => Some((-256, 0)),
                                        "ArrowDown" => Some((0, 256)),
                                        "ArrowUp" => Some((0, -256)),
                                        _ => None,
                                    };
                                    if let Some((dx, dy)) = delta {
                                        ev.prevent_default();
                                        pdf_viewer.update(|v| v.pan_by(dx, dy));
                                        render_pdf_tiles();
                                    }
                                }
                            >
                                <canvas class="sharp-canvas" id=SHARP_ID aria-hidden="true" width="0" height="0" hidden></canvas>
                                <canvas
                                    class="engine-canvas"
                                    id=CANVAS_ID
                                    aria-hidden="true"
                                    on:click=on_canvas_click
                                    on:wheel=on_canvas_wheel
                                ></canvas>
                                <div class="engine-overlay" hidden=live(move || !engine_view.get().rich || word_pending())>
                                    <RichOverlay editor=rich view=engine_view strings=strings locale=locale />
                                </div>
                                <SceneCanvasOverlays surface=scene_surface strings=strings on_op=apply_scene_op />
                                <Show when=live(move || is_pdf_document.get())>
                                    <PdfOverlayView
                                        pdf_viewer=pdf_viewer
                                        pdf_search=pdf_search
                                        strings=strings
                                        actions=wathaeq_view_actions
                                    />
                                    <MarkLayer studio=studio viewer=pdf_viewer strings=strings />
                                </Show>
                            </div>
                            <DraftReview
                                draft=draft_shown
                                blocked=draft_blocked
                                on_apply=apply_draft
                                on_discard=discard_draft
                                strings=strings
                            />
                            <aside class="document-outline" aria-labelledby="outlineTitle" hidden=live(move || !engine_view.get().rich)>
                                <h2 id="outlineTitle">{live(move || if ar() { "مخطط المستند" } else { "Outline" })}</h2>
                                <div id="documentOutline"></div>
                            </aside>
                            <div class="engine-semantics" id=SEMANTICS_ID aria-hidden=live(move || editable.get().to_string())></div>
                        </section>
                        </Show>
                        <Show when=live(move || studio.with(StudioState::is_open) && studio_engine.get().is_some())>
                            <StudioPanel
                                engine=Signal::derive(move || studio_engine.get())
                                studio=studio
                                place=studio_place
                                strings=strings
                                on_act=act_in_studio
                                on_close=close_studio
                            />
                        </Show>
                        <input type="file" id="studioListFile" hidden accept=".csv,.tsv,.tab,.txt,.json"
                            on:change=move |ev: ev::Event| on_studio_file(ev, true) />
                        <input type="file" id="studioPdfFile" hidden accept=".pdf"
                            on:change=move |ev: ev::Event| on_studio_file(ev, false) />
                    </div>
                </div>

                <AppGridView
                    route=route
                    filename=filename
                    strings=strings
                    on_launch=app_grid_launch
                />
            </section>

            <SideRailView strings=strings />
        </main>

        <div class="document-status">
            <Show when=live(is_editor_open)>
                <span class="editor-meta" id="editorMeta">{word_meta_text}</span>
            </Show>
            <EngineBarView
                engine_view=engine_view
                mode=engine_mode_sig
                strings=strings
                actions=engine_bar_actions
            />
            <StatusBarView
                filename=filename
                status_live=status_live
                status_assertive=status_assertive
                strings=strings
            />
        </div>
        <div
            class="toast"
            class:show=live(move || {
                let message = toast_message.get();
                message.is_some()
                    && (filename.get().is_none()
                        || status_assertive.get()
                        || seen_message.get() == message)
            })
            id="toast"
            role="status"
            aria-live="polite"
        >
            {live(move || toast_message.get().unwrap_or_default())}
        </div>
    }.into_any()
}

/// Touch accessibility landmarks helper so wasm32 checks retain landmark symbols.
pub fn verified_landmarks() -> [Landmark; 7] {
    let _ = FocusTarget::OpenFileButton;
    [
        Landmark::SkipLink,
        Landmark::Banner,
        Landmark::DocumentToolbar,
        Landmark::LanguageSwitcher,
        Landmark::MainWorkspace,
        Landmark::RegionalCloudRail,
        Landmark::StatusBar,
    ]
}

/// Run one step of the sheet's input queue on its state.
fn sheet_step(
    grid: RwSignal<JadawelGridState>,
    formula: RwSignal<FormulaBarState>,
    step: impl FnOnce(&mut JadawelGridState, &mut FormulaBarState) -> Vec<SheetEffect>,
) -> Vec<SheetEffect> {
    grid.try_update(|g| formula.try_update(|f| step(g, f)))
        .flatten()
        .unwrap_or_default()
}

/// How long the sheet waits for any answer from its worker before it asks again.
const SHEET_ANSWER_MS: u64 = 6_000;

/// The laid out size of the drawing canvas, in CSS pixels; zero before layout.
fn canvas_css_size() -> (f32, f32) {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(CANVAS_ID))
        .map_or((0.0, 0.0), |c| {
            (c.client_width() as f32, c.client_height() as f32)
        })
}
